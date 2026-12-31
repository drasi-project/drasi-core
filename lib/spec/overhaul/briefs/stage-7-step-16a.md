# Stage 7, step 16a, part 1: a logged graph begins on a log with data

YOUR TREE IS A COPY: `<work>/.overhaul/trees/wf/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/th`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=4 NEXTEST_TEST_THREADS=4` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. Your share is 4 processors, also for
repeated runs: never run more than 4 test programs at once.
Your name for messages and labels is `s7-16a`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer repairs failures in the engine: every file of `lib/src/graph/engine/controller/` (`ctl/`) and
  of `ctl/reconcile/` that is not yours, with `lib/src/management/runtime/`, `lib/src/lib_core/api.rs` and
  `lib/src/status.rs`. Your files under `ctl/` are `data_flow/logged.rs`, `data_flow.rs` and
  `tests/logged.rs`. `ctl/launch.rs` and `ctl/event_loop.rs` are his: see task 2.
- One engineer changes the window of the join in `graph-flow/` and `graph-runner/` (all of both crates).
  CHANGE NOTHING THERE. If a task cannot be done without a change of the runner, stop that task, tell `main`
  what is missing, and go on with the others.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

Short: `ctl/` = `lib/src/graph/engine/controller/`.

## What this step is
Example: `orders` -> `big-orders` -> `email`, with `graph: { kind: logged, stateStore: disk }`.

**Today.** The engine opens the log of `disk` and makes the logged runner (`ctl/data_flow/logged.rs`,
`makes_the_logged_runner`), but only for a log with no data: with data it answers "a start of a logged graph
with its data is not built yet" and every component waits for ever. A host cannot declare such a graph
(`Check::graph`), so everything here is reached by the unit tests of `ctl/tests/logged.rs` only.

**The design.** `lib/spec/rules/computation-graph.md`, L4 and LG1 to LG5; in `lib/spec/graph_flow_logged.qnt`
the actions `crash` and `follow`, and `awake` of `lib/spec/lcg.qnt`. Read them first. After a crash no
component has an object: every node is Pending, is built again, and starts if it is to run. The data is as
`disk` has it, and each new object goes on from there: the same places, state, numbers and epoch (LG2, LG4).
A component whose beginning `disk` does not have begins again, with the same epoch. What the definition no
longer has is erased through the line (LG3).

**This part** makes the engine begin on a log with data. The runner can do it already: `Runner::logged`
(`graph-runner/src/runner.rs`) begins from data, erases with its first write what the log has and the given
graph lacks, and `Runner::built(.., true)` goes on from the data also in a new process.
**The next part** (another engineer, after the join's window is merged) lets the runner keep a component that
has no plan at the start. Until then the rule of task 3 holds.

## Tasks
1. **A log with data is begun on.** `makes_the_logged_runner` no longer refuses when `log.stored_through()` is
   above 0. The components are Pending, are built, and go on with the places, the state and the numbers that
   `disk` has (LG4, L4). One whose beginning `disk` lacks begins again. `open_erases` stays empty and every
   switch stays on in this part (they are the next steps).
2. **The first build in a new process keeps the data.** Today `kept` is empty in a new process, so
   `ctl/launch.rs` calls `wired.built(false)`, which erases. In a logged graph the runner must get
   `built(.., true)` for the first object of a component in a process, for a new object after a failure, and
   for one after a resource came back (LG2). `false` is only for a component that is to begin again (a change
   that loses its data, G6): keep that as the callers say it today. Decide it in `Wired::built`
   (`ctl/data_flow.rs`) if you can, so that `ctl/launch.rs` does not change. If a line of `ctl/launch.rs` or
   `ctl/event_loop.rs` must change, change only that line and name it in the report. A memory graph behaves
   as before: prove it with the tests that are there.
3. **No runner is made from a part of the graph** (`choices.md`, the picks of step 15: "A runner is never made
   from a part of the graph so that the first write erases the rest"). Today `desired_flow` and `whole_graph`
   leave out a component whose type is not registered, whose ports cannot be read, that waits for its change,
   or that the trial runner refuses. With a log that has data that would erase its data, and make its readers
   begin again. So in this part: when the log has data and a component of the desired graph would be left
   out, the engine makes no runner, closes the log, writes nothing, and every component waits; the cause
   names the components that have no plan and why. It tries again when the desired graph changes (as
   `ItsLog::Waits` does with `revision`). With an empty log everything stays as it is today.
4. **What the definition no longer has is erased by the first write, and nothing else is** (LG3). The runner
   does it; show it with a test through the engine.
5. **A `disk` that opens past its limit, or that panics in `open_log`, fails no component.** All wait and name
   `disk`, and the engine tries again (T2). An `open_log` that was given up at its limit does not block the
   next try (read what `log_opens` does with the task of a try that timed out, and what the store does with
   a second `open_log` of the same name while the first still runs; if the store keeps the name taken, say
   so in the report and repair it where it is yours).

## Decided for you
- A second process is a second instance on the same store, with the SAME component IDs: with new IDs the
  first write erases everything (LG3). Find the smallest honest way for a unit test to have the same IDs
  (read how `lg2_a_log_that_has_data_is_not_begun_on` makes its second instance, and whether an entry of a
  definition can give its `id`). Say in the report how you did it.
- The whole graph waits for its store, and a store that does not do its part fails no component (step 15).
- A switch is on, and no erase is open, at the start in this part.
- `kind: logged` stays refused for a host (`Check::graph`, `HostFacts::runs_a_logged_graph`). Do not remove it.

## Not in this part
A component without a plan that keeps its data (the next part, in the runner). Waits of the other calls
(`command`, `leaves`, `disconnect`, `remove`), the switch after a restart, an erase that a crash cut, a change
of ports or inputs, a removal, `status()` of the store, the end of the refusal of `kind: logged`. Any change
in `graph-flow/` or `graph-runner/`. Any change of a model or a rule.

## Tests
Unit tests in `ctl/tests/logged.rs`, with the helpers that are there. The scripted store
(`components/scripted/src/state_store.rs`) can fail a write, crash at or after one, hold a write or its
answer, count writes and `restart()`. It cannot hold or panic `open_log`: wrap it in the test module.
- `lg4_a_start_with_data_goes_on`: replaces `lg2_a_log_that_has_data_is_not_begun_on` (one line for it in
  `lib/spec/overhaul/deleted-tests.tsv` if the name goes; read the header of that file). An order before the
  restart and one after it both reach `email`, once each, with numbers that go on and the same epoch; the
  state of `big-orders` is the one from before (`crash`, LG4, LG2).
- `lg4_a_load_that_was_cut_begins_again`: a crash of the store during the load of `big-orders`; after the
  restart it loads again, with the same epoch (`awake`). If the engine cannot reach this without a change of
  the runner, say so and leave the test out.
- `lg2_a_graph_with_a_component_without_a_plan_waits_and_erases_nothing`: the second instance lacks the type
  of `big-orders`: no runner, all wait, the cause names `big-orders`, the log has what it had. A third
  instance with the type goes on with the data (task 3).
- `lg2_an_object_after_a_failure_goes_on`: `big-orders` fails in a step and is retried; no reader loses its
  place and no number begins again (`aNewObjectGoesOn`).
- `lg3_what_the_definition_lacks_is_erased_at_the_start`: the second instance has no `email`; the log has
  nothing of `email` after the first write, and all of `orders` and `big-orders` (LG3, LG5).
- `t2_a_log_that_opens_too_late_is_tried_again`, `t2_a_panic_of_open_log_fails_no_component` (T2).
- `l4_a_new_process_over_rocksdb_goes_on`: the first test on the real store (`on_disk` in the test file).

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s7-16a-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s7-16a/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph -p drasi-state-store-rocksdb --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Delete what loses its last user; add no `allow`.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph -p drasi-state-store-rocksdb --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph -p drasi-state-store-rocksdb --all-targets -- -D warnings` (and once for `-p drasi-lib` with `--features otel-context`), `cargo fmt -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph -p drasi-state-store-rocksdb -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The new tests 20 times in a row: `cargo nextest run --locked -p drasi-lib -E 'test(/logged/)' --stress-count 20`.

## Report (final message, at most 30 lines)

First: how the engine begins on a log with data, in the order of the calls, and where `built` gets `true`. Then how a test gets the same component IDs in a second instance. Then what task 5 found about a second `open_log`. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 150 minutes.
