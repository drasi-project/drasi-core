# Step 27 of the removal: the pipes go

YOUR TREE IS A COPY: `<work>/.overhaul/trees/un/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/th`.
Your name for messages and labels is `op-27`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `sd1` joins the task of an instance that was still alive after `shutdown` returned:
  `lib/src/graph/engine/controller/data_flow.rs` (`DataFlow::close`, the `Drop` of `Running`), `graph-runner/src/runner.rs`,
  and the bench `lib/benches/core_resource_soak*`.
- `s7-2` and `s7-3` build the logged graph in `core-types/`, `shared-tests/` and `graph-flow/`.
- `fq2` writes in `components/state-stores/*`, `shared-tests/` and `core/src/index_cache`.
Nobody else writes in `lib/src` now, except `sd1` in the one file named above.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

The owner wants "outdated duplicate code" and "old dead code" gone and one way for everything. The data
between components moves in `drasi-graph-runner` over `drasi-graph-flow`: one buffer for each OUT port with a
position for each reader (rule C2). The pipes of the older data path (`lib/src/graph/pipe*`: bounded,
broadcast, ranked, retained and QoS pipes, their stores and admission) carry nothing any more: the compiler
still gives each connection one fixed pipe, the engine still makes and binds it, and nothing sends through
it. Steps 20 to 26 of the removal deleted the loops, the positions, the older bootstrap, the older traits,
the messages between neighbours, the older recovery, the outputs and the observation of all of them. This
step deletes the pipes. It changes no behavior of a component and no state change.

Read first: the root `AGENTS.md`; `lib/AGENTS.md` (search "pipe": every sentence that names one is yours to
correct); the survey `<work>/.overhaul/surveys/old-path-removal.md`
(sections 1.1 and 1.2: every row whose step is 27; 1.4; 1.5 "Places that a deletion must not miss"; section 2
for the tests: every row that names step 27; 3 for the public names; 4.2 row 27; question 9 of section 5,
answered below); `<work>/.overhaul/scratch/op-23/unreachable-for-27.txt`
(what the last step left without a caller in `graph/pipe/qos`); the brief and the report form of the last
step: `<work>/.overhaul/briefs/old-path-23-25.md`.
The survey was written before steps 14 to 26: where it and the code of your tree differ, the code is right.

## First, before you delete (half an hour): what the pipe tests knew about a cut write

The logged graph (stage 7 of the plan) will get crash tests: the process ends at a chosen write, and after
the restart the graph is as the store has it. The recovery and replay tests of the pipes
(`lib/src/graph/pipe/**/tests*`, `lib/tests/pipes/*`, and what is left of `persistent_faults` in
`lib/tests/support/`) hold real cases of a write that was cut: a crash between two writes, a retry that
must not become new input, a write that was neither confirmed nor refused, a store that fails at a chosen
moment, a reader that comes back at an older position. Write
`<work>/.overhaul/scratch/op-27/cut-write-cases.md`: one line for each DISTINCT case (not each
test): what is cut and where, what must be true afterwards, and the name of one test that shows it. At most
60 lines. It is a list for the engineer of the crash tests; it judges nothing.

## What goes

- `lib/src/graph/pipe.rs` and `lib/src/graph/pipe/*` (with `qos/incarnations.rs`, which the last step moved
  there, and `shared_storage`), `graph/engine/reaction_batching` if only the pipes use it.
- `DesiredPipe` and the pipe of an edge in `graph/engine/topology` (with `envelope_codec`, `input_merge` and
  what else the survey's row gives to step 27), in `engine/snapshot`, `engine/preview`, `engine/commit`,
  `engine/event_loop`, `engine/error` (`PipeDefinitionError` and the pipe causes), the binding of pipes in
  `controller/deploy` and `controller/reconcile/realize`, the pipe ends of `graph/engine`'s fields.
- `PipeEntity`, `SubscriptionPipeEntity`, `PipeRepresentation`, `GraphEntityKind::Pipe` and their links in
  `graph/inspection/entities`, and the items of the topology source for pipes in `graph/inspection/items`.
- The fixed pipe that the compiler gives each connection (`lib/src/definition/`: search "bounded" and
  "32"), the pipe in the stored form of a connection (`management/record`, `management/change`,
  `management/references`) and in the export. A stored configuration that still holds a pipe: look at how
  `management/removed.rs` and `drasi_contracts::definition::REMOVED_KEYS` refuse the other removed things,
  and do the same (a refusal with a text that says what to write now, never a silent drop). If the JSON
  schema of the change record or of the written form is generated, regenerate it
  (`DRASI_UPDATE_SCHEMAS=1 cargo test --locked -p drasi-contracts --features schema -- schema_matches`).
- `ResourcePurpose` values, claims and capability names that only a pipe used
  (`components/contracts/src`: search "pipe", "qos", "journal", "sharedQos", "delivery tracking"); the
  metric names of the contracts' catalogue that only a pipe fed are NOT yours (a later step on observation
  decides them): list them in the report.
- Every call, field, import and re-export of what you delete, in the code that stays and in `lib.rs`,
  `test_fixtures`, `lib/tests/support` (`pipe_profiles`, `persistent_faults`, `feed`, `graph_fixtures`,
  `graph_run`, `results`, `metrics` go with their last test), and each dependency of `lib/Cargo.toml` that
  nothing uses afterwards (the survey names candidates: `rmp-serde`, `sha2`, `tokio-stream`; check each with
  a build, and leave `Cargo.lock` consistent: `cargo check --locked` must pass, so if a dependency goes, run
  one `cargo check` without `--locked` for the workspace and say so).

## What stays

- A CONNECTION stays, with its states: `Declared`, `Bound`, `Failed` (`BindingState`), what a component waits
  for, the order of a reconciliation by connections (`lib/AGENTS.md`: "A connection is made by the commit
  that adds it"; "Reconciliation orders its steps by data dependencies"). Only the pipe OBJECT that hung on
  a connection goes. A connection is bound when the data flow has it (`DataFlow::connected`,
  `check_edge_compatibility`). `conformance.py` must pass with 0 state changes that are not allowed, and
  every test named after a rule passes unchanged. If a rule-named test reads something that you delete,
  stop and say so in the report instead of changing the test.
- Everything that the new data path uses: `controller/data_flow.rs` (it is `sd1`'s: change there only what a
  deletion forces), `graph/component_stores.rs`, `graph/component_type.rs`, `update_plan`, the six hooks, the
  registry.
- The parts of step 29: `ComponentFactory`, `ComponentTypeFactory`, `ConstructionContext`, the assessment
  and the plans of an update, `controller/compatibility`. Cut the calls into what you delete from them. A
  new line of the unused-code list inside those parts is NOT yours to remove: put it in
  `unreachable-for-29.txt` in your scratch folder. Every other new line is yours.
- `apply_operations`, `ChangeRequest::provide`, `ComponentConstruction::External`: later stages.
- Isolation groups (question 9 of the survey, answered): the compiler generates no bridge until stage 9 of
  the plan and refuses a connection that crosses two groups. So the pipe of a bridge goes with the other
  pipes, and the refusal stays. The crates outside the build (`components/host-sdk`, `components/bridge`,
  `components/instance-host`, the network plugins) use the QoS channel: they are not built, not yours, and
  they are written again on the new contract in stages 9 and 10. Do not edit them.
- A public name of `drasi_lib` that only the deleted code gave goes with it. List each in the report.

## Tests

A test whose subject is only code that this step removes is deleted with its line in
`lib/spec/overhaul/deleted-tests.tsv`. Its header comment goes with the other headers at the top of the
file, and its lines at the END of the file: "The nineteenth group left when the pipes went (step 27 of the
removal of the older form):", with the causes of the header of the file. A test of a rule that used a
deleted helper is rewritten on the scripted components (`components/scripted/`,
`lib/src/test_fixtures/scripted.rs`), with every assertion kept. A whole test program of `lib/tests/` that
is empty afterwards goes, with its entry in `lib/Cargo.toml` and in `.config/nextest.toml` if it has one.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label op-27-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/op-27/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts --tests` and only the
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
  `cargo nextest run --locked -p drasi-lib -p drasi-contracts --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-contracts --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -p drasi-contracts -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

What went, by file or folder, in lines. The public names that went. The stored forms that changed, and how a stored pipe is refused. What is now unreachable for step 29 (the file in your scratch folder, with its count by folder). The dependencies that went. The metric names that only a pipe fed. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 240 minutes.
