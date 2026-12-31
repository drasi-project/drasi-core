# Merge 1: bring two finished steps together in the main tree

Tree: `<work>/drasi-core` (branch `main-cg`; nothing is
committed and you commit nothing; do not use `git stash`, `git checkout` or `git reset`). You are its only writer
until you report.

Two engineers worked from one common state ("base") in two trees:
- **"main" = slice 2, failures and ends** (the controller): `stop` gets `Abort` after every failure; what ended the
  work (`EndedBy`) is kept with the object that comes back (`HeldObject::Back { object, ended_by }`); a component
  of the contract has its link and its object in ONE value (so that neither can be used without the other);
  `disposed` answers with an error for an object that the runner still has; `rests` only where the runner's list
  has it; a failure during a drain reaches the caller; a drain that reaches its limit is aborted; who asks for a
  start comes from the start request, not from the count of retries; new tests
  `lib/tests/management/failures_and_ends.rs`.
- **"real-query" = slice 5, the real query inside DrasiLib**: a component takes its IN ports from the inputs of
  the definition; the plan of a component comes from `component_stores::plan` (new file
  `lib/src/graph/component_stores.rs`), with the store of its indexes; the store of a component is closed after
  the hook `dispose` and erased when the data is erased; a component whose store, identity or secret store is
  absent waits; a member that the runner refused is added again at a later change; new tests
  `lib/tests/management/real_query.rs` and `stores.rs`.

The primary has merged file by file with `git merge-file`. Files that only one side changed are already in place.
Three files have conflict markers (`<<<<<<< main`, `=======`, `>>>>>>> real-query`):
`lib/AGENTS.md` (1), `lib/src/graph/engine/controller/data_flow.rs` (4), `lib/src/graph/engine/controller/launch.rs` (2).
Four more were merged without a conflict and may still not fit together: `lib/src/graph/component/lifecycle.rs`,
`controller/dependencies.rs`, `lib/tests/management/main.rs`, `new_data_path.rs`.

For reference, the three versions of every merged file (read only, beside the repositories under
`<work>/.overhaul/trees/`):
`base-j2/drasi-core/` (the common state), `m1-main-before/` (the main side before the merge, the seven merged
files only), `s5at5/drasi-core/` (the real-query side). The reports of the two steps are summarised above; the
briefs are `.overhaul/briefs/lib-slice-2.md` and `lib-slice-5.md`.

## What to do

1. Resolve every conflict so that BOTH steps keep their behaviour. Take the structure of the main side where the
   two differ in form (the one value for link and object, `ended_by` with the object, the error for an object that
   the runner still has), and carry the real-query side's additions into that structure (the store that is closed
   and erased after `dispose`; `again` and who starts; the plan from `component_stores::plan`; the test in
   `data_flow.rs` for the member that the runner refused). In the launch file, one of the two sides computes who
   asks for a start from the count of retries: the main side replaced that on purpose (the start request says
   it); keep the main side's way.
2. Then make it compile (`cargo check -p drasi-lib --tests`), and fix what the two sides broke for each other
   outside the marked places (a call with a changed signature, a moved field). Change nothing else: no clean-up,
   no reformatting of lines you do not need to touch, no new behaviour.
3. Run, in this order, and report each summary line:
   - `cargo nextest run --locked -p drasi-lib --test management failures_and_ends new_data_path real_query stores`
   - `cargo nextest run --locked -p drasi-lib --no-fail-fast` (main had 1,664 passed and 9 skipped; the real-query
     tree had 1,665 passed and 8 skipped; expect about 1,685 passed and 9 skipped; say exactly what you get, and
     explain every test that fails or is missing)
   - `cargo clippy --locked -p drasi-lib --all-targets -- -D warnings`, `cargo test --locked --doc -p drasi-lib`,
     `cargo fmt -p drasi-lib -- --check`, `make check-code-names 2>&1 | grep -c "^OK"` (prints 1),
     `make check-publish-cycles`, and the conformance record as `lib/spec/AGENTS.md` describes it.
4. A test that fails after the merge and passed on its own side is a real meeting of the two steps: find which
   behaviour is right by the rules (`lib/spec/rules/computation-graph.md`) and repair the code, not the test. If
   the rules do not decide it, stop and report the case.
5. `lib/AGENTS.md`: keep every true sentence of both sides, once.

Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
`export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
`python3 lib/spec/overhaul/timed.py --label m1-<what> -- <command>`. The first `cargo check --tests` after the
merge takes one to three minutes (one thread over a large crate). Do not edit `plan.md`, `choices.md`,
`status.md` or `call-sites.md`.

## Report (final message, at most 20 lines)

Each conflict in one line: what you kept from each side. What you had to change outside the marked places. Any
test where the two steps met, with your ruling and the rule. The summary line of each run. What you could not
confirm.

Budget: 60 minutes.
