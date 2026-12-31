# The tutorial stories as tests through the public API

YOUR TREE IS A COPY: `<work>/.overhaul/trees/ud/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tf`.
Your name for messages and labels is `st1`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-21` deletes the loops, the positions and the older bootstrap in `lib/src/graph/*`.
- `sd1` repairs the end of the tasks at a shutdown (`lib/src/graph/engine/controller/data_flow.rs`, `graph-runner/src/runner.rs`).
- `s6-1` and `s6-3` change the stored record of a change and the open of a stored configuration (`lib/src/management/*`, `components/contracts/src/configuration_change*`).
You write TESTS ONLY, in new files. You change no file of `lib/src`, `graph-runner`, `graph-flow` or `components/contracts`: a defect that a story shows is a FINDING for the primary, not yours to repair.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

The owner will review that DrasiLib works correctly, and that its API and the written form of a definition
are right, before any plugin is moved. The design models were checked on the graphs of the Drasi Server
tutorials, and the page `lib/spec/background/tutorial-stories.md` tells 17 stories on those graphs in words:
what a user does, and what the design says happens. No test runs those stories on the real code yet. This
step writes each story that a graph in memory can run as a test: the real query component, a definition in
YAML as a user writes it, sources and reactions of the kit, and only what a host can call.

Read first: the root `AGENTS.md`; `lib/AGENTS.md` (the first section, and the lines on tests of a host);
`lib/spec/background/tutorial-stories.md` (all of it); `lib/spec/tutorial_graphs.qnt` (the graphs);
`lib/spec/rules/computation-graph.md` (the rules that the stories name); the page
`lib/spec/overhaul/call-sites.md`, sections 2.2 (a whole graph), 3 (the host's methods) and 4 (the written
form with all its keys); the crate `components/test-graph/` with its tests (`tests/test_graph/larger.rs` has
graphs with real queries; `page.rs` the examples of the page); `lib/tests/management/real_query.rs`. The
tutorials themselves are in `<work>/learning-drasi-server/tutorials` (read only): take the query texts and the
shape of the rows from them, so that a story runs the queries that a user of the tutorial runs.

## What to build

A second test program of the crate `drasi-test-graph`: `components/test-graph/tests/stories/main.rs` with one
module for each tutorial (`getting_started.rs`, `containers.rs`, `building_comfort.rs`, `trading.rs`,
`no_tutorial.rs`) and a module of shared graphs (`graphs.rs`: each graph of "The graphs" of the page as one
YAML text, with the names of the tutorial: `my-postgres`, `all-messages`, `log-reaction`, ...).

- One test for each story, named `story_NN_<what it says>` (for example
  `story_01_the_graph_starts_in_any_order`). Where a story has several numbered points that can fail on their
  own, more than one test, each named after the story.
- Each test goes through `TestGraph` and the public API of `DrasiLib` only (`apply`, the shortcuts, `start`,
  `stop`, `set_flow`, `remove_component`, `retry_component`, `settled`, `status`, `component`, `graph`,
  `needs_fixing`, `idle`). No sleep and no retry: wait with `idle()`, `settled`, `wait_for` or a gate of a script.
- Each test asserts what the story says in its numbered points: the rows that a reaction got (none lost, none
  twice, where the story says so), the state of each component, what `needs_fixing` names, the answer of a
  refused request. Assert the exact rows and states, not only "something arrived".
- The queries are real Cypher queries of the tutorial, run by `drasi-continuous-model-query`. A source is a
  scripted source that the test pushes rows into; a reaction is a scripted reaction whose records the test
  reads.
- Stories for a graph in memory, in one process: 1, 2, 3, 4, 5, 6, 9, 11, 13, 14, 15, 16, 17. Write these.
- Stories 7, 8, 10 and 12 need a store on disk, a restart of the process or a timer of a query across a
  restart. First check what the code can do today (a state store for the indexes of a query works:
  `lib/tests/management/stores.rs`; the test graph has no `restart()` yet). Write the part of each that runs
  today, and say in the report exactly what is missing for the rest. Do not build the missing part.
- Larger graphs: story 13 adds many queries to a graph that has only sources (the Trading tutorial). Build it
  with the real number of queries of the tutorial.

## When a story does not hold

The page says what the DESIGN does. Where the code does something else, that is the most useful result of
this step. Do not change the story, do not weaken the assertion and do not repair the library. Keep the test
as the story says, mark it `#[ignore = "finding N: <one line>"]`, and give in the report for each finding:
the story and its point, what the page says, what the code did (the assertion text), and the smallest steps
that show it. Before you call it a finding, check with the rules page and the model that the story is right,
and that the test does not wait for something the design never promises.

Also report, as notes for the owner's review of the API and the written form: every place where the YAML of
a tutorial graph was awkward or surprising to write, every method that a story needed and the API lacks, and
every answer of the API that did not say enough to act on.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label st1-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/st1/`. While you work use `cargo check --locked -p drasi-test-graph --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- (Not for you, you change no library code:) the unused-code list. Skip this point:
  `cargo rustc --locked -p drasi-lib --lib --message-format=short -- --force-warn dead_code --force-warn unused_imports --force-warn unused_variables 2>&1 | grep "warning: " | sed -E 's/:[0-9]+:[0-9]+: / /' | sort > <a file in your scratch folder>`
  and compare the two files (`comm -13 before after`): every line that is new is yours to remove, and what
  only the removed code called goes with it. Give both counts in the report.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-test-graph --no-fail-fast`,
  `cargo clippy --locked -p drasi-test-graph --all-targets -- -D warnings`, `cargo fmt -p drasi-test-graph -- --check`,
  `python3 lib/spec/overhaul/rule_tests.py`, `python3 lib/spec/overhaul/page_examples.py --check`, and the new
  tests 20 times: `cargo nextest run --locked -p drasi-test-graph --test stories --stress-count 20`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 45 lines)

For each story: its tests and whether they pass, are ignored with a finding, or are written in part. Each finding as the brief says. The notes on the API and the written form. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 200 minutes.
