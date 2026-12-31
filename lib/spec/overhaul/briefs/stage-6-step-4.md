# Stage 6, step 4: one plan for a change

YOUR TREE IS A COPY: `<work>/.overhaul/trees/uy/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tf`.
Your name for messages and labels is `s6-4`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- Another engineer writes in `graph-runner/` (a watcher, then the runner with a log), one in `components/state-stores/rocksdb/`,
  and one works on the design models (not in your tree).
- `op-30` deletes unused code all over `lib/src` and the re-exports of `lib.rs`, `graph.rs` and `management.rs`. It does not
  edit your files. If you delete the last user of a function in another file, leave the function: say so in your report.
You write: `lib/src/management/runtime/{update_planning, apply}.rs`, `lib/src/graph/engine/update_plan.rs` and its tests, `lib/src/management/{updates, journal}.rs`; the tests of the rule in `lib/tests/management/drasilib_unit.rs`; the
contract text of `ConfigurationSession::commit` (`lib/src/management/store.rs`, the rustdoc only) and the stores of the
tests that keep that promise. If another file of `lib/src` must change by more than a call, STOP and tell `main`.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

DrasiLib as a host sees it is defined by `lib/spec/drasilib_unit.qnt` and `lib/spec/unit_change.qnt` (in words:
`lib/spec/rules/drasilib-as-a-unit.md`). Two of their rules are not in the code:

- **A later definition replaces the plan of an earlier one.** Today a request that changes a component whose
  earlier update is not complete is refused, in three places (`refused_updates` in `runtime/apply.rs`,
  `plan_updates` in `runtime/update_planning.rs`, `new_updates` in `management/journal.rs`), and the contract of
  `ConfigurationSession::commit` promises the refusal. The rule: the newest accepted definition is what the
  graph works toward; the commit closes the earlier operation of that component, and the plan of the new one
  is made from what the component runs with now.
- **What a change loses is the plan.** A component type answers what a change loses: nothing, the object, or
  the data (`contract::Loss`, asked through `TypeDescription::loss_of`). Since step 29 of the removal nothing
  else plans an update, but the plan is still stored and carried in the older words (`ComponentUpdateMode`
  with `InPlace`, `Restart`, `Recreate`, and the data part beside it). The plan becomes the answer itself, in
  one place, so that the preview (`preview.loses` of the API page, a later step) and the switch (steps 5 and 6)
  read the same value.

## Read first

- `<work>/.overhaul/surveys/stage-6.md`: sections 1, 2.1 (the table "today" and "Not to be kept"), 2.5 (the first
  row has the name of the test of the first rule), the row of step 4 and the notes under the table.
- Sections 2, 3 and 5 of `lib/spec/rules/drasilib-as-a-unit.md`, the header of `lib/spec/drasilib_unit.qnt`
  (the list "Where DrasiLib differs today": its fourth point is your first rule) and the actions of that model
  that accept a definition. Read the action before you rely on what it allows. The model is the rule; if it
  has no answer for a case you meet, write the case down for `main` and take the reading that changes least.
  You do not edit the header: when your step makes a point of it untrue, say so in the report.
- `lib/AGENTS.md`, the paragraph "Updates are separate from the lifecycle" (it describes today's code and
  must be true again when you end) and the paragraph on the configuration change.
- The code: your files, `lib/src/graph/component_type.rs` (`loss_of`, `PlannedChange`), and how the controller
  reads a plan (`graph/engine/controller/{launch, event_loop, instance}.rs`, `reconcile/realize.rs`): read
  only, they are the files of steps 5 and 6.

## What to do

1. The first rule, test first: in `drasilib_unit.rs`, the test that the survey names in 2.5, through the
   public API only, with the scripted components (an update of `big-orders` that is not complete because its
   hook is held; a second definition for it is accepted, the first one ends as replaced, and the component ends
   with the settings of the second). See it fail, then take the three refusals out and make the commit close
   the earlier operation. Say in the report what "closed" is in the journal and how a process that opens the
   stored configuration afterwards sees it (it must not carry out the replaced operation).
2. The second rule: one type for the plan of an update, made of the answer `Loss` (and what the change still
   needs beside it, if anything: say what and why). The stored form of a plan in the journal follows it; no
   older stored form is read (there are no users). The words `InPlace`, `Restart`, `Recreate` leave your
   files. Where the controller still reads the older words, give it ONE function that turns the plan into
   them, in `update_plan.rs`, with a comment that says steps 5 and 6 remove it; do not edit the controller.
3. The update that a stopped component retains (`held_updates`, `rebuild_stopped_updates`, `waiting_restarts`):
   the survey says it goes from the planning, because a stopped component is switched at once when the staged
   object exists. That is steps 5 and 6. Take out of the planning only what no test of today's behaviour
   needs; where a test pins the retained update, keep that part and list it for step 6. Do not change what a
   stopped component does today.
4. Tests: the `u4_…` tests that exist pass unchanged, except one that pins a refusal that the rule removes (it
   turns around: say which). Unit tests of the plan type beside it. At the end, the whole test program
   `management` and `python3 lib/spec/conformance.py`.

## What not to do

- No staged object, no switch, no all-or-nothing change: those are steps 5 to 9.
- No change of a model, a rule or a property. No change of `components/contracts` (the stored types of a
  configuration change that plugins use stay as they are; if the plan cannot be stored without a change there,
  STOP and tell `main` with the smallest change).
- No edit in the controller files, and none in the files `op-30` owns beyond a call that must follow a new name.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-4-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-4/`. While you work use `cargo check --locked -p drasi-lib -p drasi-test-graph --tests` and only the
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
  `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -p drasi-test-graph -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The first rule: the failing test, the three refusals, what "closed" is in the journal, a new process. The second rule: the plan type as code (a few lines), its stored form, the one function for the controller. The retained update: what went, what stays for step 6 and which test pins it. Tests that turned around, by name. `lib/AGENTS.md` lines corrected. The lists for the merge in your scratch folder. What the models did not answer. What you could not confirm. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 180 minutes.
