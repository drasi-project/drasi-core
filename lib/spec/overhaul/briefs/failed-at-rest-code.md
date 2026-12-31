# Failed at rest: a component that is Stopped or Blocked becomes Failed directly

YOUR TREE IS A COPY: `<work>/.overhaul/trees/wj/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/th`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=4 NEXTEST_TEST_THREADS=4` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. Your share is 4 processors, also for
repeated runs: never run more than 4 test programs at once.
Your name for messages and labels is `bfr`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer works in `lib/src/management/`, `lib/src/lib_core/api.rs` and `lib/src/status.rs` (the keeping
  of the configuration). Change nothing there.
- One engineer writes new test files under `lib/tests/management/` (`unit_replay.rs`, `unit_runs/`), and one
  works in `graph-runner/` and at one place of `lib/src/graph/engine/controller/data_flow/logged.rs`.
  Change nothing there.
- Your files: `lib/src/graph/component/lifecycle/model.rs`, and under `lib/src/graph/engine/controller/`
  (`ctl/`) `completion.rs`, `switch.rs`, `observations.rs`, and the tests named below. Another file of `ctl/`
  only where a writer of Failed is (task 4), and then name it in the report.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

Short: `ctl/` = `lib/src/graph/engine/controller/`.

## What this step is
Example: the reaction `email` is Stopped. The host changes a setting of `email`, and the object of `email`
refuses it. Or: `email` is Blocked, because its sender `big-orders` left the graph, and its object refuses a
new setting.

**Today.** The table of the states (`lib/src/graph/component/lifecycle/model.rs`, `TRANSITIONS`, 36 rows)
reaches Failed only from Stopping. So for a component at rest `publish_way_to_failed_at_rest`
(`ctl/completion.rs`) publishes three states that never were: Stopped, Starting, Stopping, and then the caller
publishes Failed. No hook is called on that way. A host that follows the states sees `email` start and stop,
and it did neither.

**The design.** The owner decided on 2026-12-31 (`lib/spec/rules/decisions.md`, line 106; rule P3 of
`lib/spec/rules/computation-graph.md`; rules 17 and 60 of `lib/spec/rules/drasilib-as-a-unit.md`): a component
at rest, Stopped or Blocked, becomes Failed directly, with no hook, in two cases: its object refuses a new
setting, or its damaged object comes back when a change is put back. Read the three texts first.

**The models in your copy have it already** (I put them there; they are not in the stack that you start
from, and you do not change them): `lib/spec/component_state.qnt` has the rows `(Stopped, Failed)` and
`(Blocked, Failed)` in `TRANSITIONS`, `failedAtRest`, and the check `onlyAChangeOfAHostFailsAtRest` (in the
state model alone no component fails at rest); `lib/spec/unit_change.qnt` has the two cases (search
`failedAtRest` there). The long runs of the model checker on these texts are not through yet. If one finds
a fault, `main` tells you.

**This step** makes the code follow: one publication from Stopped or Blocked to Failed, and nothing else
uses the two rows.

## Tasks
1. **The table.** `TRANSITIONS` of `model.rs` gets the two rows (38). The test `the_transitions_are_the_models`
   compares the table with the text of the model: it fails before your change and passes after it.
2. **One publication.** A component at rest whose object refuses a new setting is Failed in ONE publication:
   the lifecycle Failed, the failure, `realization` Created and an empty `waiting_for` in the same update, so
   that the state (`ObservedComponent::state()`) goes from Stopped to Failed, or from Blocked to Failed, and
   through nothing else. `publish_way_to_failed_at_rest` goes, or becomes the one function that does this
   publication: choose, and keep ONE function as the only place that publishes Failed from rest. Its two
   callers are `Operations::fail_operation` for `Operation::Reconfigure` (`ctl/completion.rs`) and the put-back
   of a damaged object (`ctl/switch.rs`).
3. **No hook, no start.** No `start` and no `stop` is called on that way, today and after. The old way
   published Starting and Stopping: read what follows those two states in the controller (a stop that is
   due, `publish_stopping_if_started`, `failure_stop`, the count of retries, `pending_auto_start`) and make
   sure that nothing of it happens for the direct way. A component that a person had stopped stays not to
   run (`to_run`).
4. **Nothing else uses the two rows** (`onlyAChangeOfAHostFailsAtRest`). List every place that publishes
   Failed (search `ComponentLifecycle::Failed` under `lib/src/graph/`; known: `ctl/completion.rs`, also near
   the branch with `slot.damage()`, `ctl/switch.rs`, `ctl/operations.rs`, two places of `ctl/shutdown.rs`).
   For each: the cause, and the states that it publishes before Failed. A place that can publish Failed for
   a component at rest for another cause than the two keeps the way that it has today. Change no behaviour
   there. If one of them publishes a change of state that the table does not have, say so and do not
   repair it.
5. **The helper of the tests.** `publish_state` (`ctl/observations.rs`, tests only) publishes the states on a
   path of the table, the shortest one. With the two rows the shortest path to Failed can be another one
   than before. Find each test that reaches Failed through it, and make sure that it still tests what it
   names: where a test needs a component that failed while it ran, it must still go through Stopping.
6. **The words.** `lib/AGENTS.md` names `publish_way_to_failed_at_rest` and says "the one function that
   publishes the states of the table on that way": make that sentence true. The docs of the functions that
   you change say the rule in the words of P3.

## Decided for you
- The flow of the data is not told: for the flow a component at rest is at rest before and after.
- A refusal is terminal as today: a retry request is refused, and the way out is a replacement, a new
  definition or a removal. Nothing of that changes.
- `lib/spec/lifecycle_differences.tsv` stays empty, and no check is made weaker. `lib/spec/conformance.py`
  judges the record of the state changes of the tests against the table of the model: the three made-up
  states must be gone from that record, and nothing new may be "not allowed".

## Not in this step
Any change of a model, a rule or a document for people (`lib/docs/` has a picture with an old line; leave
it). The retries, the kept removals and the other points of the engine repairs. `lib/src/management/`.

## Tests
- `u4_a_stopped_component_that_refuses_is_failed` and
  `u4_a_stopped_component_that_refused_stays_stopped_after_the_next_definition`
  (`lib/tests/management/drasilib_unit.rs`), `u6_a_damaged_object_comes_back_failed`
  (`ctl/tests/open_change.rs`): keep what they assert, and add that the state was never Starting or
  Stopping on the way (through `watch()` in the first two, through the publications in the third).
- New unit tests in the tests of `ctl/`, each asserting the exact list of published states:
  `p3_a_stopped_component_that_refuses_becomes_failed_directly`,
  `p3_a_blocked_component_that_refuses_becomes_failed_directly` (its `waiting_for` is empty in the same
  publication as Failed), `p3_a_damaged_object_of_a_blocked_component_comes_back_failed_directly`, and
  `p3_a_running_component_that_refuses_still_stops_first` (the way through Stopping, with its `stop` hook,
  is as before).
- `p3_no_hook_is_called_on_the_way_to_failed_at_rest`: the scripts record no `start` and no `stop`.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label bfr-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/bfr/`. While you work use `cargo check --locked -p drasi-lib --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: `lib/src/lib.rs` still allows it for the whole crate, so a clean compile proves nothing. Before
  your first change and after your last one run
  `cargo rustc --locked -p drasi-lib --lib --message-format=short -- --force-warn dead_code --force-warn unused_imports --force-warn unused_variables 2>&1 | grep "warning: " | sed -E 's/:[0-9]+:[0-9]+: / /' | sort > <a file in your scratch folder>`
  and compare the two files (`comm -13 before after`): every line that is new is yours to remove, and what
  only the removed code called goes with it. Give both counts in the report.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib --all-targets -- -D warnings` (and once with `--features otel-context`), `cargo fmt -p drasi-lib -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The new tests 20 times in a row: `cargo nextest run --locked -p drasi-lib -E 'test(/p3_|u4_a_stopped|u6_a_damaged/)' --stress-count 20`.
  `python3 lib/spec/conformance.py` once at the end (it runs the tests with a record; give its summary line).

## Report (final message, at most 30 lines)

First: each place that publishes Failed, one line each: the function, the cause, and the states that it publishes before Failed. Then which code uses each of the two new rows. Then what followed Starting and Stopping on the old way, and how you made sure that none of it happens now. Then each test whose path through `publish_state` changed. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 120 minutes.
