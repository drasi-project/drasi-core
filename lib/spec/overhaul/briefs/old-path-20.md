# Step 20 of the removal: no code of the older component form runs any more

YOUR TREE IS A COPY: `<work>/.overhaul/trees/tx/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/te`.
Your name for messages and labels is `op-20`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-28` takes the claims and fingerprints of the older form out of the compiler: `lib/src/definition/*`,
  `lib/src/management/*`, `components/contracts/src/definition/*`.
- `tg1` builds the crate `drasi-test-graph`: `components/test-graph/`, `components/scripted/`, `graph-runner/`, and a few
  added lines in `lib/src/builder.rs`, `lib/src/lib_core/api.rs` and the seam to the runner
  (`lib/src/graph/engine/controller/data_flow.rs`: it only adds lines there).
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

The owner wants "outdated duplicate code" and "old dead code" gone and one way for everything. `drasi-lib`
still holds two engines: the one that runs components of the contract through `drasi-graph-runner`, and the
older one with its loops, pipes and positions. Since the last step no caller can hand an object of the older
component form to the graph. So every arm that handles such an object is dead. This step removes those arms.
After it, no code of the older form runs, and the steps after it only delete what nothing reaches.

Read first: the root `AGENTS.md`; `lib/AGENTS.md`; the survey `<work>/.overhaul/surveys/old-path-removal.md`
(section 1.2: every row whose step is 20; section 4.2, row 20; section 4.3); the model
`lib/spec/component_state.qnt` (header and the state changes: the controller implements it, and
`python3 lib/spec/conformance.py` compares every state change of the tests with it); rules P1 to P14 of
`lib/spec/rules/computation-graph.md`.

## What goes (the survey's rows for step 20)

- `graph/engine/node`: the five older variants of `NodeObject` and each arm for them. The variant of the
  contract is then the only one, so the enum goes too.
- `graph/engine/controller/launch`: `run_node` and every branch where `link.is_none()`.
- `graph/engine/controller/instance`: the older fields of `Instance` (`sequences`, `incarnations`, `inputs`,
  `reaction_batch`, `input_progress`, `outputs`, `bootstrap`, `rejoins_inputs`) and of `InstanceSlot`
  (`description`, `query_api`, `source_schema_reader`, `output_readers`, `recovery`, `uses_*_progress`,
  `handler`, `observers` and the rest that only an older object fills).
- `controller/completion`: the peer notices, `activation_failed`, the switch of a subscriber of an edge.
- `controller/drain` and `controller/stop`: `release_blocked_sends` with `released_sends`.
- `controller/operations`: the peer drivers and control handles.
- `controller/shutdown`: `cleanup_blockers`, the clean-up order by replay progress. The order of a clean-up
  is the order of the connections (P14).
- `controller/states`: the arms for a pause that an older object learns from `quiesce`.
- `controller/reconcile/prepare`: the check of an admission, the binding of pipes for an older object, the
  constructors of older objects.
- `graph/engine/execution`: the variant for a processing task of the older loop.
- First take `observe` out of `emissions.rs` and `cancelled` out of `flow.rs`, as the survey says.
The engineer of the last step found these unreachable now; check each and remove what belongs to this step:
the five `NodeObject` variants, `run_node`, the older fields of `Instance`/`InstanceSlot`; `SourceAdmission`
and activation; `GraphError::ConnectionRefused` and the compiler's refusal of a connection between the two
forms; the `SubscriptionPipe` entity; `TopologyBindings.readiness_required`; two hand-driven older tests
in `lib/tests/graph/contracts.rs`.

## What stays

- The supplied-object path (`ChangeRequest::provide`, `ComponentConstruction::External`,
  `TopologyBindings.components`): stage 6.3 needs it. `apply_operations`, `ComponentFactory`,
  `PluginSet::component_factories`, `FactoryRegistry::register`: stage 9 and step 29.
- The FOLDERS of the later steps are not deleted here, though this step makes them unreachable: the loops and
  positions (`engine/{edge_delivery, emissions, processing, flow, state_lane, reaction_*, input_progress,
  port_progress, position_binding, recovery}`, step 21), `graph/bootstrap*` and `graph/query` (22), the older
  traits and contexts (23), `graph/control`, `peers`, `connections` (24), `graph/recovery*`, `graph/output*`
  (25), the observation of the older loops (26), `graph/pipe*` (27). Cut the calls into them from the code
  that stays. For the unused-code list this means: a new line inside one of those folders is NOT yours to
  remove; put it in a file `unreachable-for-21.txt` in your scratch folder (it is the input of the next
  step). Every other new line is yours.
- No state change of a component of the contract changes. `conformance.py` must pass with 0 not allowed, and
  every test named after a rule passes unchanged.

## Tests

A test whose subject is only code that this step removes is deleted with its line in
`lib/spec/overhaul/deleted-tests.tsv`, under a new header: "The fourteenth group left when no code of the
older component form runs any more (step 20 of the removal of the older form):", with the causes of the
header of the file. A test of a rule that used an older object is rewritten on the scripted components
(`components/scripted/`), with every assertion kept.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label op-20-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/op-20/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts --tests` and only the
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

What went, by file, in lines. What is now unreachable, for step 21 (the file in your scratch folder, and its count by folder). Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 200 minutes.
