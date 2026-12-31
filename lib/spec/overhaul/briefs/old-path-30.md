# Step 30 of the removal, the last: no code without a user is left in `drasi-lib`

YOUR TREE IS A COPY: `<work>/.overhaul/trees/ux/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/th`.
Your name for messages and labels is `op-30`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- Another engineer writes in `graph-runner/` (a watcher, then the runner with a log), one in `components/state-stores/rocksdb/`,
  and one works on the design models (not in your tree).
- `s6-4` changes the planning of an update: `lib/src/management/runtime/{update_planning, apply}.rs`, `lib/src/graph/engine/update_plan.rs` and its tests, `lib/src/management/{updates, journal}.rs`. Do not edit those files; none of the unused code is in them.
You write in `lib/` only (its `src`, its tests where a deleted name was used, `lib/AGENTS.md`, `lib/Cargo.toml`).
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

Steps 1 to 29 took the older component form, its data path, its pipes and its registry out of `drasi-lib`.
What they left behind without a user is still there, under one line of `lib/src/lib.rs`:
`#![allow(dead_code, unused_imports, unused_variables)]`. The owner asked for a crate with no outdated,
duplicate or dead code. After this step that line is gone, `#![deny(unused)]` holds, and the public surface of
the crate has no name that nothing in the build uses and the API page does not show.

## Read first

- `<work>/.overhaul/surveys/old-path-removal.md`: section 4 (the three rules, the row of step 30).
- `<work>/.overhaul/scratch/op-29/for-30.txt`: what the engineer of step 29 found for you (five lists). It
  comes from a search by name: check each name yourself before you delete it.
- `lib/spec/overhaul/call-sites.md` (the API page): a public name that the page shows stays, also with no user yet.
- `<work>/.overhaul/surveys/stage-6.md`, sections 2.2 and 2.3 and the table of steps: stage 6 builds the staged
  object (step 5), the switch (6) and the object that a program supplies (11) on code of `lib/src/graph`. A name
  that those sections say a step builds on stays, with one line in your report; the rest of a dead path goes.
- `lib/AGENTS.md` and the root `AGENTS.md`.

## What to do

1. Take the `allow` line out of `lib/src/lib.rs` and build. Today that gives 55 warnings (the list of the last
   check is `<work>/.overhaul/scratch/main/unused-m45.txt`). Remove each cause: delete the code that has no user;
   never silence a warning with an underscore, an `allow` or a `cfg`. Where a value is unused because a caller
   forgot to use it (an answer that is dropped, an error that is not looked at), that is a fault and not dead
   code: repair it with a test, or stop and tell `main` if the repair is not small.
2. Deleting code uncovers more: go on until `cargo clippy --locked -p drasi-lib --all-targets -- -D warnings`
   is clean with no `allow` for unused code anywhere in `lib/src` (grep for `allow(dead_code`, `allow(unused`;
   a documented exception of a shared test fixture under `lib/tests/support` may stay, with its reason).
3. The public surface. For each re-export of `lib/src/lib.rs`, `lib/src/graph.rs` and `lib/src/management.rs`:
   it stays when the API page shows it, or a crate of the build or a test of this crate uses it, or stage 6
   builds on it (above). Else it goes, and so does the item when nothing inside the crate uses it. Types that
   live in `drasi-contracts` stay there: the crates that are out of the build until stage 9 import them from
   there. `python3 lib/spec/overhaul/api_surface.py` before and after; say what changed.
4. The lists 2 and 3 of `for-30.txt` (a construction with no maker, public calls with no caller): delete what
   has no user and no later step, with the commands and the arms that only they reach.
5. Inner types that are `pub` and cannot be reached from outside: `pub(crate)` (`unreachable_pub` warns).
6. `lib/Cargo.toml`: a dependency or a feature that no file of `src`, `tests` or `benches` names goes. Install
   no tool for this; search by name and build.
7. A test that only tested deleted code goes, with a line in `lib/spec/overhaul/deleted-tests.tsv` (the form of
   the file is in its head; add your lines at the end, under one comment line for this step). A test of
   behaviour that stays is never deleted to make the build pass.
8. `lib/AGENTS.md`: correct each line that your deletions make untrue, in the same change.

## What not to do

- Nothing outside `lib/`. Nothing in the planning files of `s6-4` (above).
- No change of behaviour: every test that stays passes unchanged. If a test fails after a deletion, the code had
  a user: put it back and find out which.
- No new `allow`, no underscore names, no `#[cfg(test)]` around production code to keep it.
- No change in `lib/spec` but `deleted-tests.tsv`.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label op-30-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/op-30/`. While you work use `cargo check --locked -p drasi-lib -p drasi-test-graph -p drasi-continuous-model-query --tests` and only the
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
  `cargo nextest run --locked -p drasi-lib -p drasi-test-graph -p drasi-continuous-model-query --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-test-graph -p drasi-continuous-model-query --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -p drasi-test-graph -p drasi-continuous-model-query -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The 55 warnings in three numbers: code deleted, a fault repaired, other. The lines of `lib/src` before and after. The public names that went, in groups, each group with where the type lives now for a crate that is out of the build. What stays for stage 6, with the step. The dependencies that went. The tests that went (count; the tsv has the lines). `api_surface.py` before and after. The lists for the merge: `changed.txt`, `added.txt`, `deleted.txt` in your scratch folder. What you could not confirm. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 180 minutes.
