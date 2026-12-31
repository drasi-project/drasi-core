# A task of an instance is still alive after `shutdown` returned: find it and join it

YOUR TREE IS A COPY: `<work>/.overhaul/trees/ub/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb2`.
Your name for messages and labels is `sd1`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-28` takes the claims and fingerprints of the older form out of the compiler: `lib/src/definition/*`,
  `lib/src/management/*` (the compiler, `store` for `persistent_configuration_claims`, `runtime/*`), `components/contracts/src/definition/*`.
- `op-21` deletes the loops, the positions and the older bootstrap: `lib/src/graph/engine/*` (with `controller/`),
  `lib/src/graph/bootstrap*`, `lib/src/graph/query*`, `lib/src/graph/test_clock*`, and their tests.
- `s6-1` gives the stored record of a change its new fields: `components/contracts/src/configuration_change*`,
  `lib/src/management/{journal,store,memory}.rs`, `lib/src/management/journal/`, `lib/src/management/change*`.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

A host that builds and shuts down instances must get everything back when `shutdown` returns: no task, no
open store, no memory. The bench `lib/benches/core_resource_soak.rs` builds a whole `DrasiLib` instance in
each cycle and checks file descriptors, the count of tokio tasks and live memory. On a runtime with two
worker threads it fails now and then: 1 of 16 runs of 1,024 cycles, and 2 of 2 runs of 16,384 cycles. The
one failure text that was read says "Tokio task count did not return to baseline". Memory did not grow. On
a current-thread runtime 1,024 cycles passed. So one task of an instance is still alive for a moment after
`shutdown` returned.

A candidate, from reading and NOT proven: `DataFlow::close` in
`lib/src/graph/engine/controller/data_flow.rs` aborts the task that carries the events of the runner
(`postman.abort()`) and does not wait until it has ended; `Drop for Running` does the same. Other places
that abort without a join: `graph-runner/src/runner.rs` (`ends` aborts the tasks of the components; check
that `have_ended` really waits for each), `lib/src/management/pruning.rs` (its `Drop`; its `end` waits).
`lib/AGENTS.md` has the rule: "Use `workers` for ownership-before-spawn and cancellation-safe joining. Never
... treat an abort request as completed cleanup."

## What to do

1. Read the head of the bench for its arguments. Build it unoptimised
   (`cargo bench --locked -p drasi-lib --bench core_resource_soak --profile dev --no-run`) and run the binary
   for the multi-thread case until you have the failure and its text at least twice. Give the counts.
2. Find WHICH task is alive. Prove it (for example: count tasks around each step of the shutdown, or name the
   tasks), do not guess. If there is more than one, find each.
3. Repair it so that `shutdown` returns only after the task has ended: an abort is followed by the join of
   that task, also when the shutdown is cancelled and called again (`close` "can be called again"). Do not
   add a sleep, a poll or a retry. Keep the change as small as the cause allows; `op-21` deletes code in the
   same folder, so touch nothing in `controller/` beyond what the cause needs.
4. Add one test in the crate that owns the cause, on a runtime with two worker threads: after the shutdown
   (or the end of the runner) no task of the instance is alive. It must fail before your repair and pass
   after it, 50 of 50 with `cargo nextest run ... --stress-count 50`. Name it by what it says.
5. Run the bench binary again: 4 runs of 16,384 cycles multi-thread, 2 runs of 1,024 current-thread, and one
   `replacement` run if the bench has that case. Give every result line.

No state change of a component changes: `conformance.py` must pass with 0 not allowed.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label sd1-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/sd1/`. While you work use `cargo check --locked -p drasi-lib -p drasi-graph-runner --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code (only if you add or remove a function): `lib/src/lib.rs` still allows it for the whole crate.
  Before your first change and after your last one run
  `cargo rustc --locked -p drasi-lib --lib --message-format=short -- --force-warn dead_code --force-warn unused_imports --force-warn unused_variables 2>&1 | grep "warning: " | sed -E 's/:[0-9]+:[0-9]+: / /' | sort > <a file in your scratch folder>`
  and compare the two files (`comm -13 before after`): every line that is new is yours to remove, and what
  only the removed code called goes with it. Give both counts in the report.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib -p drasi-graph-runner --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-graph-runner --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -p drasi-graph-runner -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

Which task it was and how you proved it. The repair, by file. The bench results before and after. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 150 minutes.
