# Stage 7, step 15: one store for the graph, under DrasiLib

YOUR TREE IS A COPY: `<work>/.overhaul/trees/wc/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/th`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=5 NEXTEST_TEST_THREADS=5` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. Your share is 5 processors, also for
repeated runs: never run more than 5 test programs at once.
Your name for messages and labels is `s7-15`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer repairs failures under `lib/src/graph/engine/controller/` (`ctl/operations.rs`,
  `ctl/completion.rs`, `ctl/switch.rs`, `ctl/stop.rs`, `ctl/start.rs`, `ctl/event_loop.rs`,
  `ctl/open_change.rs`, `ctl/to_run.rs`). Your files under `ctl/` are `data_flow.rs`, `deploy.rs`,
  `reconcile/commit.rs`, `reconcile/realize.rs` and the new test file. In every other file of `ctl/`, and in
  `engine.rs`, change only the lines that your work forces, keep them in one place, and list them.
- One engineer works in `lib/src/management/request.rs` and `lib/src/management/runtime/` (an object of the
  program in an all-or-nothing change), and one writes tests only under `lib/tests/management/`.
- Nobody works in `graph-runner/`, `core/`, `components/scripted/` or the RocksDB store now. Change in
  `graph-runner/` only what you cannot do without, and say why: the runner is ready, and its `world.rs` is a
  file of step 16.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

"The rules" are `lib/spec/rules/computation-graph.md`, "the page" is `lib/spec/overhaul/call-sites.md`, "line
n" is a line of `lib/spec/rules/decisions.md`. `ctl/` is `lib/src/graph/engine/controller/`, `def/` is
`lib/src/definition/`, `mgmt/` is `lib/src/management/`.
## What this step is
Example: `orders` -> `big-orders` -> `email`, with the store `disk`. `big-orders` keeps state and an index.
**Today** the engine makes a memory runner for every graph. A component can keep its indexes in a store of its
own choice. Its state is in memory, so one that needs its state on disk waits.
**The design**: M1, L1, L2, C7, T2, D2, LG2 and LG5 of the rules, and lines 24, 41, 59 and 93.
- L1: "Each step of a component goes to `disk` whole: its state, its positions and what it sent."
- `lcg.qnt` has one `disk` for the whole graph. Its action `logged` puts a step on the one `line`, and `store`
  moves the first of the line to `disk`. `AHEAD` is `stepsBehind`. In `graph_flow_logged.qnt` a new object
  goes on from what the graph kept (`follow`), and a `crash` gives the whole graph back as `disk` has it.
**This step** opens the log in the one store of a logged graph, makes the runner with `Runner::logged`, and
takes the state, the index and the archive of each component from that log.
**Step 16** makes each later call able to wait. It adds a start with data, the switches, a removal, orphans on
the line and the state of the store in `status()`. This step also makes the build, the start and the stop of a
component of a FRESH graph wait for the store. A host is still refused a logged graph (`Check::graph`,
`def/compatibility.rs`), so the tests of this step build one below the public API.
## What is there
**The runner is ready** (`graph-runner/src/runner.rs`, `beginning.rs`).
- `Runner::logged(runtime, options, LogOptions { log, steps_behind }, WholeGraph { components, inputs,
  open_erases })` is async and reads the log. A refusal has written nothing. `Runner::new` is sync and empty.
- "What the log has and this lacks leaves the log with the first write, with all of its data." (`WholeGraph`)
- Until the log has that first write every call has to wait. With `stepsBehind: 0` each call after a call
  waits too. `Runner::with_room` is the one helper that waits and calls again.
- A plan with `state` or `index` is refused (`RunnerError::HasItsOwnStore`). `prepares` and `built_with` are
  refused (`NotInALoggedGraph`). `ComponentPlan` has the role, so it knows each reaction (L3).
**The engine makes its runner too early for a log** (`ctl/data_flow.rs`).
- `follow_graph` is sync and cannot refuse. The first call that has a component makes the runner
  (`DataFlow::follow`, `Running::new`). When that fails, only the program's log says so.
- It is called in `deploy` (`ctl/deploy.rs`), `commit_desired` (`ctl/reconcile/commit.rs`) and
  `ctl/open_change.rs`. `realize_resources` (`ctl/reconcile/realize.rs`) constructs the stores after
  `commit_desired`. So the store of the log is not there when the runner is made today.
- `follow_graph` leaves out a component whose type is not registered, and one that waits for its change. One
  whose ports cannot be read is wanted, but without ports. None of the three has a `ComponentPlan`.
- `Places::follow` turns an error of a call into the problem of one component; so it would with "wait".
- `Graph::dispose` (`lib/src/graph/engine.rs`) closes the data flow, and the stores later.
**The store of a component** (`lib/src/graph/component_stores.rs`). `plan` gives the plan and a
`ComponentStore`. It is called in `Places::follow`, `DataFlow::new_place` and `DataFlow::checks_place`. It
names an index when the ports ask for one, and never `state`. `component_type::open_store` opens it before a
build. `Wired::disposed` closes it, and erases it when the component leaves.
**The needs** (`ContractType::unmet_needs`, `lib/src/graph/component_type.rs`). It reads the slot `state`:
nothing there, a store in memory, or a store on disk ("the graph cannot keep that in store `disk` yet"). The
engine asks it (`absent_for`, `ctl/dependencies.rs`), and so does check point 1 (`Basis::unmet_needs`,
`mgmt/runtime/basis.rs`), which knows only the stores of `known_stores`.
**The interface of a log** (`core-types/src/interface/graph_log.rs`): `GraphLogStore::open_log(graph_id)`
gives a `GraphLog` to one owner, and `AlreadyOpen` to a second. A log states its `durability`, and no archive.
**A store does not say that it can be a log.** DrasiLib holds each store as `Arc<dyn StateStore>`
(`QueryStateStoreResource`, `with_state_store`). `StateStore` (`core/src/graph/indexes.rs`) has no way to a
`GraphLogStore`, and nothing in `lib/src` names one.
| Store | `StateStore` | `GraphLogStore` |
|---|---|---|
| `RocksDbGraphStateStore` (`components/state-stores/rocksdb`) | yes | yes, survives as it states |
| `ScriptedStateStore` (`components/scripted`) | no, so DrasiLib cannot get it | yes, with an archive |
| `InMemoryGraphLogStore` (`core/src/in_memory_index`) | no | yes, volatile |
| `StoreInMemory` of DrasiLib, `InMemoryStateStore` of core | yes, volatile | no |
**A store that no component names is not in the graph.** `Compiler::use_store` (`def/compile/providers.rs`)
makes the entry of a store only for a component that uses it. The test `compile/tests/slots.rs` says it: "Only
stores in use have entries." So `disk` of a logged graph would never be constructed.
**An absent store of a component today.** `store_of` (`def/compile/slots.rs`) binds the ID: "A store that no
entry declares is bound by its ID, and waited for." The component is Pending with `DependencyWait::Resource`.
A store whose construction fails is a failure of the resource, and the graph tries again. No component fails.
**The ID of the graph** is the constant `INSTANCE_GRAPH_ID` (`lib/src/graph/instance/components.rs`) in every
instance. Two instances that share one store would open the same log. The ID of a component is a UUID.
**The older durability.** `lib/src/graph/recovery/` and `lib/src/graph/pipe/` have no file any more. The rest
is not of this step: `ComponentState` (`lib/src/graph/component/state.rs`), `TransactionGroup` and the
checkpoints of a bundle are step 20. `ComponentRecovery` is only in the Host SDK (stage 9).
## Tasks
1. **The engine knows the kind.** `DesiredInstance.graph` (`lib/src/management.rs`; a `GraphEntry` of
   `contracts/definition/entries.rs` with `kind`, `state_store` and `steps_behind`, where `steps_behind` left
   out is 0) reaches the
   `Graph` with the store and `stepsBehind`. A graph with nothing said is a memory graph and works as today.
2. **The store of the log is a used resource of the graph.** The compiler makes its entry although no
   component names it. The graph constructs it, keeps it while the runner lives, and releases it last. It is
   in no slot of a component. A merge that does not mention it keeps it.
3. **A store says whether it can keep a log**, and gives its `GraphLogStore`. The form: one method of
   `StateStore` (`core/src/graph/indexes.rs`) gives the `GraphLogStore`, or nothing, and nothing by default.
   So `with_state_store` stays the one way to give DrasiLib a store. `ScriptedStateStore`
   (`components/scripted`) becomes a `StateStore` that gives its log, so that DrasiLib can take it. RocksDB
   says
   yes. A store that says nothing cannot. The graph asks this in one place.
4. **The log is opened once for the graph**, after its store is there and before the first build. The name of
   the log is not the same for two instances on one store. The name is made of the ID of the instance
   (`with_id`) and the ID of the graph. An instance with another ID has another log.
5. **One function makes the runner of a logged graph.** It takes the whole desired graph as `WholeGraph`: each
   bootstrap provider before the component that names it, and every connection. It never runs with a part of
   the graph. In this step the log is empty when the runner is made. When `Runner::logged` finds data of the
   graph in it, the engine makes no runner, closes the log, and a finding says that a start with data is not
   built yet (step 16). So a component that has no plan yet (ports that cannot be read, a wait for its change)
   has nothing to lose: it is left out and added when its plan is there, as in a memory graph. Step 16 tells
   the runner of such a component, so that its data stays (LG2, P10). It has a parameter for the open erases
   and one for the
   switches, so step 16 only fills them. Until then it gets none, and every switch is as the definition says.
6. **Until there is a runner, nothing is built.** Each component of the logged graph is Pending, and a finding
   names the store and what it lacks (T2, D2). No component is Failed for it, and the change is accepted. When
   the store is there the graph goes on by itself. The same holds when no entry declares the store, and when
   the store is there and cannot keep a log: the graph waits, and the finding says which it is. `validate`
   warns where the definition alone shows it (`mgmt/warnings.rs`).
7. **`WaitsForTheStore` is never a problem of a component.** Where this step calls the runner of a logged
   graph it goes through `Runner::with_room`, behind one helper in `ctl/data_flow.rs` for step 16. In this
   step that covers the beginning, and the build, the start and the stop of a component. List in the report
   every call of the runner that does not go through the helper yet: those are step 16.
8. **No component of a logged graph has a store of its own.** Its plan names no `state` and no `index`. There
   is no `ComponentStore` to open, close or erase, at none of the three places that call `plan`.
9. **The log meets the needs.** In a logged graph `Need::IndexStore` and `Need::StateStore` are met by the
   store of the log, and no text says "the graph cannot keep that ... yet". `Need::Archive` is met when that
   store keeps one. If not, the component waits, and the text names the store of the log and `graph`, not
   `stateStore`. The engine and check point 1 give the same answer. A log that survives nothing meets the
   needs too: what a store survives is its own word (`choices.md`, 53). Whether there is an archive is the
   answer of `StateStore::has_archive` of the store that gives the log.
10. **The end.** `Graph::dispose` closes the runner, then the log (`Runner::close` does not), then releases
    the store. The same store can then be opened again in the same process. A graph whose runner was never
    made closes the log it opened.
11. **A memory graph changes in nothing.** The slots, `open_store` and the text about slice 5c stay for it.
12. **Every component of a logged graph uses the store of the log.** `resources` (`lib_core/api/graph.rs`)
    names them all in `used_by` of `disk`. A change or a removal of the entry of that store is refused as for
    any store in use (`mgmt/runtime/update_planning.rs`, the caller of `keeps_the_data`). `not_known`
    (`mgmt/warnings.rs`) knows the store of the graph. In `def/compile.rs` (`store_named`, `stores_of`,
    `is_bound_otherwise`, `losing_a_store_in_memory`) and in `builder/query.rs`, "no `stateStore` means
    `memory`" holds for a memory graph only.
13. **The words.** Root `AGENTS.md`: "DrasiLib makes memory runners only". `lib/AGENTS.md`: "no code of this
    crate follows `lcg.qnt`", "its state is always in memory". The headers of `component_stores.rs` and
    `state_stores.rs`.
## Decided for you
- "No component of a logged graph has a store of its own, so the plan of a component names none there, and one
  that does is refused." "No host reaches a logged runner before step 15." (`choices.md`, stage 7, step 10)
- "A logged graph begins with one call that takes the log and the whole graph" (`choices.md`, step 13).
- The controller must not write the wait and the second call by hand at each place (`choices.md`, step 9).
- The store states what "stored" survives, "never a rule of the graph" (`choices.md`, 54).
- "has it: the store of the log", for `Need::StateStore` (the page, 4.2).
- "A store that fails ends the graph and fails no component" (`choices.md`, step 9). The rest is step 16.
- "components in the mcg still have access to persisted state stores if they want to use them" (line 41).
- By main, on what the draft left open (these are in `choices.md` of the main tree, not in your copy): the
  step also makes the build, the start and the stop of a fresh graph wait; a store says by one method of
  `StateStore` that it can keep a log; the log is named by the instance and the graph; a log that has data is
  not begun on until step 16; the whole graph waits for its store, also for one that is not declared or that
  cannot keep a log; a log that survives nothing still meets `Need::StateStore`; the archive is the answer of
  the store that gives the log; every component of a logged graph is a user of that store.
## Not in this step
All of step 16: a start with data, and a component without a plan that keeps its data; every other call that
waits (a switch, a removal, a change of a connection or of a buffer); orphans on the line; the state of the
store in `status()`; the end of the refusal of `kind: logged`. The state of a component of a memory graph on
disk (slice 5c). `.logged()` and `restart()`
of the test graph (step 18). A log in Garnet (stage 10). Another kind or another store of the log for a graph
that runs, and isolation groups in a logged graph (the plan leaves them undecided).
## Tests
A host cannot build a logged graph yet (`Check::graph`). So these are unit tests in `ctl/tests/logged.rs`, on
`test_fixtures/scripted.rs`, with the scripted store. FIRST find out whether such a test can build a logged
graph there. If it cannot, tell `main` what is in the way before you build around it. A * needs a component
that runs.
- `m1_a_memory_graph_opens_no_log`: `big-orders` with `stateStore: disk`; the store has indexes and no log.
- `m1_every_component_of_a_logged_graph_is_in_the_store_of_the_log`: no plan has a store of its own.
- `l1_a_step_is_stored_with_its_state_its_index_and_its_records` *: fail the write of a step of `big-orders`;
  the log has nothing of that step (`theLineOfWritesHoldsEveryStepInOrder`, L1).
- `l2_the_graph_is_no_more_than_steps_behind_ahead` *: hold the store with `hold_stored`; `Runner::line` says
  so for 0 and for 2 (`diskIsNeverMoreThanAheadStepsBehind`).
- `t2_a_logged_graph_waits_for_a_store_that_is_absent`: all are Pending; the store comes, the runner has all.
- `t2_a_log_that_does_not_open_fails_no_component`: another owner has the log; it goes, and the graph goes on.
- `d2_a_store_that_cannot_keep_a_log_is_named`: a store with only indexes; the finding says what it lacks.
- `c7_the_log_meets_the_need_of_a_state_store`, `c7_a_log_without_an_archive_leaves_the_query_waiting`: the
  second with RocksDB without its archive; each in the engine and in check point 1.
- `lg2_a_log_that_has_data_is_not_begun_on`: run `big-orders`, dispose the graph, and make a second graph on
  the same store: it makes no runner, the log still has the data, and the finding names step 16's gap.
- `d2_every_component_is_a_user_of_the_store_of_the_log`, and `u_a_change_of_the_store_of_the_log_is_refused`
  (name it after the rule of the refusal that the code has for a store in use).
- `t2_a_component_of_a_fresh_logged_graph_is_built_started_and_stopped` *: with `stepsBehind` 0, and with a
  store that is held (`hold_stored`): the call ends when the store has the write, and no component is Failed.
- `l1_two_instances_on_one_store_have_two_logs`. `p6_the_store_of_the_log_goes_last`: the log is closed, then
  the store is released, and a new graph can open it.
In the units: the compiler makes the entry of the store of the log; `plan` for both kinds. In place of
`.logged()` the tests need only a definition with `graph` and a scripted store that DrasiLib can take.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s7-15-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s7-15/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph -p drasi-graph-runner -p drasi-core -p drasi-core-types -p drasi-state-store-rocksdb --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Delete what loses its last user; add no `allow`.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph -p drasi-graph-runner -p drasi-core -p drasi-core-types -p drasi-state-store-rocksdb --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph -p drasi-graph-runner -p drasi-core -p drasi-core-types -p drasi-state-store-rocksdb --all-targets -- -D warnings` (and once for `-p drasi-lib` with `--features otel-context`), `cargo fmt -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph -p drasi-graph-runner -p drasi-core -p drasi-core-types -p drasi-state-store-rocksdb -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The new tests 20 times in a row: `cargo nextest run --locked -p drasi-lib -E 'test(/logged/)' --stress-count 20`.

## Report (final message, at most 30 lines)

First: the moment at which the engine opens the log and makes the runner, with the order of the calls from a commit to the first build, as you built it. Then the call site of a store plugin that can keep a log (the method on `StateStore`, as RocksDB writes it). What you built for each task, in one line each. Every call of the runner that does not go through the waiting helper yet. Every line you changed under `ctl/` outside your own files, and in `graph-runner/`. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 200 minutes.
