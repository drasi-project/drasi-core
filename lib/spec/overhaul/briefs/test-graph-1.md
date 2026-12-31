# The test graph: one crate with which an author tests a component in the real graph

YOUR TREE IS A COPY: `<work>/.overhaul/trees/tw/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb2`.
Your name for messages and labels is `tg1`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-19` removes every way to hand an object of the older component form to the graph: `lib/src/graph/engine/*`
  (with `controller/`), `lib/src/graph/component/*`, and the tests that build such objects.
- `df2` makes the written form say what to write and repairs findings of the definition: `lib/src/definition/*`,
  `lib/src/management/*`, `components/contracts/src/definition/*`, `lib/tests/management/rules_*.rs`.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

The owner wants "to make sure we have the computation graph working with mock / test components and to make
sure the API is awesome and easy to use" before any plugin is moved, and wants "to make component
development make sense and be easy". He also said: "there will need to be tests created that include more
than 3 components. We need to make sure larger models work." The page of call sites
(`lib/spec/overhaul/call-sites.md`) shows in section 2.2 how an author tests a component in a whole graph:
with one crate, `drasi-test-graph`. The section says "planned": the crate does not exist. You build it.

Read first: the root `AGENTS.md`; the page, sections 1 (writing a component), 2 (all of it), 3.1 and 3.2 (the
host API) and 4 (the definition); the plan `lib/spec/overhaul/plan.md`, step 5.2 ("The kit", with the list
"The kit can"); `components/scripted/` (the scripted components: the first half of the kit, which exists);
how the tests of `drasi-lib` use them today (`lib/tests/support/scripted.rs`, `lib/tests/support/query.rs`,
`lib/tests/management/stories.rs` with its `host` module, `lib/tests/management/rules_metrics.rs`).

## What to build

A new crate `drasi-test-graph` in `components/test-graph/` (a workspace member; `publish` as the scripted
crate has it). It depends on `drasi-lib`, `drasi-contracts` and `drasi-scripted-components`, and uses ONLY
the public API of `drasi-lib`, as a host does. That is the point: it is the first program outside the
library that uses the new API, so every place where you want to reach into the library is a finding about
the API. Do not add a door to `drasi-lib` for it and do not use `test_support`. Send `main` each such
finding (what the page's line needs, what the public API lacks, the smallest addition you see) and go on
with the rest; `main` decides.

The call sites are those of section 2.2 of the page, as they are written there: `TestGraph::of::<C>(settings)`,
`TestGraph::from_yaml(text)`, `send`, `sent`, `settled`, `wait_for`, `script(name)` with its one-line scripts
(`fail_next`, `hold`, `fail_step`, `hold_step`, `records_per_second`, `push_when`, `provide`,
`present_state`, `present_state_as_of`, `push`, `push_as_of`), `set_graph_time`, `advance`, `core()`, and a
`prelude`. `TestGraph::of` puts a test source on each IN port of the component and a test reaction on each
OUT port. The comparison of `sent` leaves out the times that the graph stamps on a change without a time.
A logged graph does not exist yet (stage 7): leave out `.logged()`, `restart()`, `crash_at_write` and a
definition with the key `graph`, and say so in the report. Do not write a method that cannot work.

Where a line of the page cannot be built as written, or reads worse in real use than another form, do not
change the page: tell `main` the line, what you built instead and why, with the call site.

`components/scripted/` is yours too: add what the scripts of the page need. Add, do not rename: the tests
of `drasi-lib` and of `drasi-graph-runner` use it and must still pass unchanged.

## Tests of the crate (`components/test-graph/tests/`)

1. Each example of section 2.2 of the page that can run in a memory graph, as it is written, with the
   components of section 1 of the page that it names (take them from where the tests of the page's examples
   have them; `python3 lib/spec/overhaul/page_examples.py --check` shows which example each test carries).
2. One test for each line of the list "The kit can" of step 5.2 of the plan, through `TestGraph` (leave out
   what needs a logged graph).
3. Larger graphs, with data from end to end and the exact records asserted at every reaction:
   (a) twelve or more components: three sources, six or more queries of kind `drasi.continuous-model/query`
   (one joins two sources, one reads another query), and reactions; (b) the same graph while a host
   changes it: a query is added, a reaction is removed, a source is stopped and started, with the records
   of each step asserted; (c) a graph of forty components in a chain and a fan (one source, a chain of
   queries, many readers of one port), settled within a bound you measure and state.
   A real query needs the query component: see how `lib/tests/support/query.rs` gives it to DrasiLib.
No test passes by a fixed sleep: wait with `settled` or `wait_for`. Run each new test 50 times in a row
(`--stress-count 50`) before you report.

Before you write the crate, send `main` the public surface you will build: each type and method with its
signature, in at most 40 lines. Then go on without waiting.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label tg1-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/tg1/`. While you work use `cargo check --locked -p drasi-test-graph -p drasi-scripted-components --tests` and only the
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
  `cargo nextest run --locked -p drasi-test-graph -p drasi-scripted-components --no-fail-fast`,
  `cargo clippy --locked -p drasi-test-graph -p drasi-scripted-components --all-targets -- -D warnings`, `cargo fmt -p drasi-test-graph -p drasi-scripted-components -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
  Also at the end, because the scripted crate is used there: `cargo nextest run --locked -p drasi-lib -p drasi-graph-runner --no-fail-fast`.
  The unused-code rule of `drasi-lib` applies only if you change `drasi-lib`. The new crate has no `allow` of unused code, and
  `cargo doc --locked -p drasi-test-graph --no-deps` is clean.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The public surface as built. Each line of section 2.2 of the page: built as written, built in another form (why), or left out (why). Each finding about the public API of `drasi-lib`. The measured bound of test 3 (c). Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 300 minutes.
