# Stage 6, step 7: the driver serves requests while it carries out a change

YOUR TREE IS A COPY: `<work>/.overhaul/trees/ug/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.
Your name for messages and labels is `s6-7`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-23` deletes the older traits and contexts, the messages between neighbours with readiness, the older recovery and
  the output catalogue: `lib/src/graph/component/*`, `lib/src/graph/control*`, `lib/src/graph/recovery*`,
  `lib/src/graph/output*`, `lib/src/graph/incarnations*`, `lib/src/graph/engine/*` (with `controller/`),
  `lib/src/graph/runtime/inspection*`, `lib/src/management/pruning*`, and three files of the compiler for one kind
  (`lib/src/definition/{compile,schema}.rs`, `components/contracts/src/definition/removed.rs`).
- `op-26` deletes the observation of the older loops: `lib/src/observability/*`, `lib/src/metrics/*`,
  `lib/src/lib_core/ops/metrics_ops*`, the telemetry and logging methods of `lib/src/lib_core.rs` and the builder, and
  the observations in `lib/src/graph/engine/control.rs`.
- `sd1` joins the task of an instance that was still alive after `shutdown` returned:
  `lib/src/graph/engine/controller/data_flow.rs` (`DataFlow::close`, the `Drop` of `Running`), `graph-runner/src/runner.rs`
  (`ends`), and the bench `lib/benches/core_resource_soak*`.
- `st1` makes the tests of the tutorial stories exact: `lib/tests/management/stories/*`, `lib/tests/fixtures/stories/*`.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

DrasiLib gets a second way to change a graph: all-or-nothing, with a put-back (unit rules 18 to 23, 52 to 58;
model `lib/spec/drasilib_unit.qnt`). Such a change can be withdrawn by the host, it has a time limit, and
while it is open every other definition is refused with "a change is in progress" (rules 52 and 53). None of
that can be built today, because the driver of an instance carries out a whole change inside one command:
its loop (`Driver::run` in `lib/src/management/runtime/driver.rs`) awaits the reconciliation, and no other
command is looked at until it has ended. A withdrawal would wait for the very change it wants to end.

This step changes ONLY that, and no behavior that a host can see except that an answer comes sooner: the
carrying out of a change becomes work that the loop polls beside its commands. Every change is still best
effort. The later step that builds the open change (step 9) then adds the refusal, the time limit and the
withdrawal at the places you make.

Read first: the root `AGENTS.md`; `lib/AGENTS.md` (the lines on the driver, the configuration store, the
shutdown driver and management close); `lib/spec/rules/drasilib-as-a-unit.md` rules 18 to 23 and 52 to 58;
the survey `<work>/.overhaul/surveys/stage-6.md` (section 2.1, the row of step 7 in section 3, and risk 1 of
section 4); `lib/src/management/runtime/driver.rs`, `handle.rs` and `lib/src/management/runtime.rs` whole.

## What to build

1. **Find out first, with tests, what happens today.** List every command that the loop serves. For each,
   write down what a caller sees today when the command arrives while a change is being carried out: it
   waits for the change, or it is answered at once because it never goes through the loop. Write the tests
   of the list below BEFORE you change the loop, see which pass and which hang (use `in_time` of the test
   support, never a sleep), and keep that table for the report.
2. **The loop.** The carrying out of an accepted change is a future that the loop holds and polls in the
   same `select` as its command channel. While it is in flight:
   - a command that only READS (the committed and the used configuration, an export, the picture of the
     graph, an entry, a preview, `settled` for a revision that is already settled, a receipt) is answered at
     once, from the state as it is at that moment. An answer is never torn: it is the state before the
     change was accepted or the state after it, as the same call would give when no change were under way;
   - a command that CHANGES the configuration (a definition, a shortcut, a removal, a snapshot restore,
     making values permanent, a completion of an update) keeps today's behavior: it takes its turn after
     the change in flight, in the order of arrival. Keep them in one ordered queue of the driver;
   - a shutdown or a close keeps today's behavior and today's order (`lib/AGENTS.md`: the shutdown driver
     queues its drain behind reconciliation; management close retains its accepted request).
   Make ONE function that decides this for a command (answer now, wait its turn), as a `match` over the
   command type with no wildcard arm, so that a new command cannot be forgotten and step 9 has one place to
   add "refuse".
3. **What the change in flight owns.** `pending_deprovision`, `finish_directives`, `finish_ready_updates` and
   the confirmation of an update are written for a loop in which nothing else happens meanwhile. For each,
   say what it reads and writes of the driver, and make that safe: the future owns what it needs and hands
   its result to the loop, which alone changes the driver's state. No lock around the whole driver (that
   only moves the wait), no polling, no sleep, no channel from the driver to itself that can fill.
4. **The stack.** The future of the driver is large: the debug test
   `automatic_default_logging_and_shared_shutdown` passes with a stack of 1,800 KiB and fails with 1,700 (a
   test thread has 2,048). Find that border before your change and after it (run the test with
   `RUST_MIN_STACK` set to the number of bytes, on a thread that the test harness makes), and box what your
   change adds so that the border does not rise. Give both numbers.
5. Do not change `effective_factories` or how the driver gets its factories: a removal step rewrites that
   next. Do not add a field, a parameter or a timer that nothing uses yet.

## Tests

A new module `lib/tests/management/during_a_change.rs`, through the public API of `DrasiLib` only, with the
scripted components (a hook of a component is held with a gate of its script, so that a change stays in
flight for as long as the test wants). Do not name them after a rule: rule 53 is not built by this step.

- `a_read_is_answered_while_a_change_is_carried_out`: with a change in flight, each read of the public API
  returns in time, and gives the definition that was accepted.
- `a_second_definition_takes_its_turn_after_the_first`: two definitions, the first held; the second returns
  when the first is carried out, both are applied, in the order of arrival, and the revisions follow.
- `a_removal_during_a_change_takes_its_turn`.
- `a_shutdown_during_a_change_ends_as_before`: what a shutdown does today with a change in flight, unchanged.
- `a_start_and_a_stop_of_a_component_during_a_change`: what they do today, unchanged (they may not go
  through the driver at all: the test says so).
- `a_change_that_fails_leaves_the_loop_serving`: the change in flight ends with a failure of a component;
  the next definition is accepted and carried out.
- Each on a current-thread runtime, and the first two also on two worker threads.

Every existing test passes unchanged. If an existing test must change, say which and why in the report.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-7-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-7/`. While you work use `cargo check --locked -p drasi-lib --tests` and only the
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
  Also the new tests 20 times: `cargo nextest run --locked -p drasi-lib --test management -E 'test(/during_a_change::/)' --stress-count 20`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The table of the commands: what each did before and does now while a change is in flight. Where the decision function is, and what the change in flight owns. The two borders of the stack. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 240 minutes.
