# A shutdown that fails now and then with "task was cancelled"

YOUR TREE IS A COPY: `<work>/.overhaul/trees/uz/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb`.
Your name for messages and labels is `fl1`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-30` deletes unused code all over `lib/src` and re-exports. `s6-4` changes the planning of an update in
  `lib/src/management/runtime/{update_planning, apply}.rs`, `graph/engine/update_plan.rs`, `management/{updates, journal}.rs`.
- Others write in `graph-runner/` and in `components/state-stores/rocksdb/`.
You write only what the repair needs, in `lib/src` (most likely the shutdown of the instance, of the controller or of the
graph resources) and its tests. Keep the change small, and name every file in your report, because `op-30` may have
deleted lines near yours.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

`shutdown_outcome_graph_resource_multi_thread` (a unit test of `drasi-lib`, made by the macro at the end of
`lib/src/management/runtime/tests/close/shutdown_outcome.rs` from `pending_resource_cleanup`, on a runtime with
two worker threads) failed once in a full test run on a loaded machine:

    shutdown_outcome.rs:362   outcome.result?   ->   "task 10 was cancelled"

It passed in the two full runs after it and in 60 of 60 repeats. The repository's rule: an intermittent failure
is a fault to find, never a test to run again. What the test does: a resource of the graph holds its cleanup; the
first `shutdown()` ends as `Incomplete` with an error; the test releases the resource; then `shutdown()` is called
twice and must be `Complete` with no error each time. In the failure one of these two answered an error whose
cause is a `tokio::task::JoinError` that says "cancelled". So some task of the shutdown was aborted, and a later
call joined it and gave the cancellation to the host as the result of the shutdown. A host would see the same.

Two older notes may have the same cause, or not (find out; do not assume):
- the plan, stage 5, "Open after step 19": the bench `core_resource_soak` fails now and then on two worker threads;
- the status row "the task that outlives a shutdown" (merge 37): `DataFlow::close` aborted a task and did not
  await it; that one is repaired, and its brief `.overhaul/briefs/shutdown-task.md` shows the probe build that
  found it (a record of every spawn, end and join).

## What to do

1. **Make it fail each time.** First find which task is "task 10" and who aborts it: read the shutdown path from
   `DrasiLib::shutdown` down (`lib/AGENTS.md` describes its rules: the shutdown driver owns its drain, a public
   waiter's deadline never cancels it, `workers` joins before reuse, a terminal failure is cached with its typed
   cause). Then reproduce: the test in a loop under load (for example the same test 200 times with
   `cargo nextest run ... --stress-count`, while a second loop of it runs; say what you used), or a probe as in
   the older brief. The goal is a test that fails EVERY time before the repair, by holding the two sides at the
   place of the race with a gate, not by sleeping and not by repeating.
2. **Say which rule is broken** before you repair. Candidates, from the rules of `lib/AGENTS.md`: an abort that
   is treated as completed cleanup; a handle that is taken before it is awaited; a second `shutdown()` that
   joins the task of the first one after a time limit aborted it; a time limit of the test set-up
   (`shutdownTimeoutMs: 1000`) that the loaded machine passed, which would make the answer `Incomplete` right
   and the test wrong. If the code is right and the test is wrong, show why with the rule, and repair the test
   so that it cannot depend on the speed of the machine.
3. **Repair it** in the smallest way that keeps those rules: no cancellation may reach a host as the result of a
   shutdown that was not cancelled, and no task is left unjoined. The new test passes 200 of 200 times, and
   the whole module `close` passes 50 of 50.
4. Look at the bench `core_resource_soak` only as far as this: does it fail for the same cause? Run it as the
   plan line says; if the cause is another one, write down what you saw and leave it.

## What not to do

- No retry of the test, no longer time limit, no `#[ignore]`, no serial group to hide a race.
- No change of what a host sees from `shutdown()` other than the repair of the fault.
- Nothing outside `lib/`. No change in `lib/spec` (if a design model has an answer for this, say which; the
  models do not cover the steps of a shutdown).

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label fl1-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/fl1/`. While you work use `cargo check --locked -p drasi-lib --tests` and only the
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
  `cargo clippy --locked -p drasi-lib --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The task that was cancelled, who aborted it, and the order of events of the failure. The rule that was broken, or why the test was wrong. The test that fails each time: its name, and N of N before and after. The repair, by file. The bench: same cause or not. What you could not confirm. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 150 minutes.
