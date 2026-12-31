# A new process begins new epochs (C9)

YOUR TREE IS A COPY: `<work>/.overhaul/trees/ui/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/th`.
Your name for messages and labels is `ep1`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-23` and `op-26` delete parts of the older data path and its observation in `lib/src/graph/*`, `lib/src/observability/*`, `lib/src/metrics/*`.
- `s6-7` changes the loop of the driver in `lib/src/management/runtime/*`.
- `fq1` repairs the queue of delayed work in `components/state-stores/*` and `shared-tests/`.
- `sd1` has just changed the end of the tasks at a shutdown in `graph-runner/src/runner.rs` and `lib/src/graph/engine/controller/data_flow.rs`: if you must write in one of these two files, keep your change to the smallest region and name it in the report.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

The id of a record is a chain of (component, port, epoch, sequence number) (rule C9). A component that
begins again begins a new epoch, so no two records have one id. After a restart of the PROCESS a memory graph
holds no logs and no positions, and the register of decisions says: every component begins a new epoch, with
a number it has not used before; without a new number two records would get the same id, one from before the
restart and one from after.

Today the code does not do that. A test of a tutorial story shows it
(`story_12_every_component_begins_a_new_epoch` in `lib/tests/management/stories/high_risk_containers.rs`,
ignored with "finding 2"): the same program runs twice on one kept configuration store, and the reaction
`discord-alerts` gets the id `…/out/1/1` in both runs, for two different records.

The decision (the primary's, recorded as choice 52 for the owner's review; do not change it, and tell `main`
if the code shows a reason against it):

- The first epoch that a process gives is the Graph Time, in milliseconds, at which the runner of the graph
  was made in this process. Each new object of a component takes the next number, as today.
- One rule for every instance, with or without a kept configuration store. Nothing is written at an open.
- The flow core does not change. Its epochs are those of the models (`graph-flow/`, `lib/spec/mcg.qnt`
  `processRestarted`: the epoch of every component goes up by one), and its tests replay runs of the models.
  The base is added where the runner makes the epoch of an id and of a position from the epoch of the flow:
  today `World::position` and the other callers of `graph_side::position` in `graph-runner/src/world.rs` and
  `graph-runner/src/world/load.rs`. Find every such place, and every place that goes the other way (a
  position that a reader or a store gives back, compared with an epoch of the flow), and make them one pair
  of functions, so that no place can forget the base.
- A test gives the clock (`DrasiLibBuilder::with_graph_clock`, `RunnerOptions::clock`), so its ids are exact
  and do not change from run to run. Without a clock the Graph Time follows the clock of the system.
- Known prices, to write into the documentation of the pair of functions: the epoch in an id is a long
  number; a clock of the system that is set back across a restart can give a number again.

Read first: the root `AGENTS.md`; `lib/spec/rules/computation-graph.md` (C8 the Graph Time, C9, B6 and B7
the complete restart, G6); `lib/spec/rules/decisions.md` (search "new epoch" and "restart of the process");
`lib/spec/overhaul/choices.md` choices 23 and 49; `graph-runner/src/runner.rs` (`Clock`, `RunnerOptions`),
`graph-runner/src/world.rs`, `graph-runner/src/world/load.rs`, `graph-runner/src/graph_side.rs` or where
`position` is; the contract's `Position` (`drasi_contracts::contract`); the ignored story test.

## What to do

1. Before any change: list every place where an epoch of the flow becomes an epoch that leaves the runner
   (an id, a position told to a component or a host, a count in `component_metrics`, a line of the log), and
   every place where one comes back. Say for each what it does with the base.
2. Make the change as above. A test of the runner first, which fails today: two runners made one after the
   other on clocks that differ, the same script, and no id of the first run is an id of the second.
   And one where the clock of both is the same on purpose: say in the test what a host gets then (the same
   ids), because that is the price of giving a clock.
3. What a component is told and what it keeps: a component of the contract can keep a position in its state
   (a reaction's place, a store on disk in a memory graph) and give it back after a restart of the process.
   Read what the runner does with a position of an epoch that it never gave (B6, B7: a reader whose place is
   not in the buffer starts completely). Add a test for it if none exists: a position kept from the first
   process is not taken for a place of the second.
4. Take the `#[ignore]` off `story_12_every_component_begins_a_new_epoch` without changing an assertion.
5. The tests that assert an exact epoch or id, in every crate you can build: keep each exact by giving it a
   clock, or compare what the test is about. List the ones you changed and why.
6. `lib/AGENTS.md` and `graph-runner`'s part of the root `AGENTS.md`: one sentence where the epoch of an id
   comes from, where it fits.

No change in `graph-flow/`. No change of a model, a rule page or the register.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label ep1-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/ep1/`. While you work use `cargo check --locked -p drasi-graph-runner -p drasi-lib -p drasi-test-graph -p drasi-scripted-components --tests` and only the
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
  `cargo nextest run --locked -p drasi-graph-runner -p drasi-lib -p drasi-test-graph -p drasi-scripted-components --no-fail-fast`,
  `cargo clippy --locked -p drasi-graph-runner -p drasi-lib -p drasi-test-graph -p drasi-scripted-components --all-targets -- -D warnings`, `cargo fmt -p drasi-graph-runner -p drasi-lib -p drasi-test-graph -p drasi-scripted-components -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The list of point 1. What a kept position of an earlier process does. The tests you changed for exact ids. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 150 minutes.
