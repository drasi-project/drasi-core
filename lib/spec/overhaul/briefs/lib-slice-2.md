# Wiring, slice 2: failures and ends

You are the only writer in `<work>/drasi-core/lib/src/graph/engine/`
(the controller) and in the tests you add. Another engineer works in a COPY of the tree on stores and on the ports
of a query; the primary merges that work into this tree later. So do not touch these files at all:
`lib/src/graph/component_type.rs`, `lib/src/graph/component_stores.rs`, `lib/src/state_stores/`,
`lib/src/definition/`, `lib/src/builder.rs`; in `data_flow.rs` leave the function `follow` (where the plan of a
component is made) as it is; and do not reformat code you do not change.

Read first: root `AGENTS.md`, `lib/AGENTS.md`, `lib/spec/AGENTS.md` (integrity rules); `lib/spec/rules/
computation-graph.md` sections 1, 5 and 10 (P2, P3, P4, P8, P9, P13, P14; S1, S3, S5; G1, G2, G4, G9);
`lib/spec/component_state.qnt` (the actions `fails`, `requestStop`, `stopReturns`, `requestStart`);
`lib/spec/overhaul/plan.md` stage 5 (slices 1 and 2) and `choices.md` choices 11, 27 and 30; the controller's
list at the top of `graph-runner/src/lib.rs` (failure; a start by a person; stop all with a drain; a shutdown that
keeps the data); the study `.overhaul/surveys/controller-wiring.md` (beside the repositories), sections 3 to 5
with the differences D1 to D3; and the review of the two steps before you,
`.overhaul/reports/review-lib-1b.md`. Nothing is committed and you commit nothing. New files: `git add -N`.

## What this step must reach

Every item: FIRST a test through the public API of DrasiLib that fails today, THEN the code. The running example:
a source `orders`, a continuous model `big-orders`, reactions `email` and `audit` (all scripted components,
registered with `with_component`).

1. **A failure stops the component at once and changes no other** (P3, P4, G2). `big-orders` fails at order 7: it
   gets `stop` with `StopMode::Abort`, it is Failed, `orders`, `email` and `audit` stay Running with no hook
   called on them, and `email` gets nothing more until `big-orders` runs again. The part of the controller that
   changes other components after a failure goes (D3), except what a component's own stop needs.
2. **Stopping from the request on** (D1; choice 11). A stop with a drain publishes Stopping when it is asked for,
   not Quiescing and Quiesced first. The record of state changes of each test stays within the model
   (`conformance.py`).
3. **`Abort` after every failure and every forced stop** (D2), also after a failed start and after a recovery
   that was aborted.
4. **Who asks for a start** (P8, G9, S5). A failure that can be retried is started again by the graph, up to the
   number of retries, and goes on at the same record. A failure for a lost place is never retried by the graph:
   the component is Failed, the list of what needs fixing names it and the input, and a start by a person ends
   the error. A person's start that the runner answers with `Failed` (the place was lost while it was stopped)
   leaves it Failed with that cause.
5. **Damaged objects** (P3). An object that a failure damaged is never started again: the next start builds a new
   object. An object is never lost and never disposed twice: after a forced stop, a time limit, or a task of the
   controller that was cancelled while the runner had the object, the next stop or dispose gets it back.
6. **Shutdown** (P14, choice 30). `shutdown()` with no `stop()` before it drains in the order of the data
   (`orders`, then `big-orders`, then `email`), so what was pushed is delivered; then it disposes everything and
   closes the runner. A step that never ends: `shutdown()` waits for the limit, then forces, and its error NAMES
   the component; a second `shutdown()` is Ok. The data is kept (only a removal erases).
7. **What 1b's tests did not reach**: a pause of a working component and its resume; a drain that is withdrawn; the
   answers of `stop()` and `shutdown()` after a panic in a step; the logs of `run` and of a step carry the
   component's scope (test it; fix it if not).

## From the review of slices 1a and 1b

The report is `.overhaul/reports/review-lib-1b.md` (15 findings; by reading only, on a frozen copy in
`.overhaul/review/lib-1b/`, so its line numbers are those of the copy and the live files have moved a little).
Read it whole. "SURE" means the reviewer followed the path in the code, not that it was seen: show each finding
with a failing test FIRST. A finding that cannot be shown: "not shown", with what you tried; do not fix it blind,
except where the fix only removes a way to go wrong (say so). Yours in this step, in this order:

- **2 and 8, first** (they carry the others): keep what ended the work (`EndedBy` of the runner) with the object
  that comes back, and take the mode of the hook `stop` from it. After every failure of the work the hook gets
  `Abort`. This is item 3 above.
- **1**: a failure during the drain of a stop is not erased. `stop()` answers with the failure, the component is
  Failed and the list of what needs fixing names it. Do this BEFORE the dead code of `drain.rs` goes: the check
  that looks unused there is the one this finding needs.
- **5**: when a drain reaches its time limit the runner is told to stop with `Abort`, and Running is never
  published while the runner still drains. The work must hear a second request.
- **6 and 7**: a damaged object or a failure that comes back through `recover` is recorded: the component is
  Failed with the cause, not Stopped with nothing to fix, and not a log line only.
- **9**: `rests` is called only where the controller's list has it (after the hook `stop`, and after a drain that
  was withdrawn with no hook), not before every `runs`, so that the runner's guard `NotAtRest` works again.
- **10 and 11**: the mistakes that cannot be written. A component of the contract has its link and its object in
  ONE value, made once (none for the older form, both for the contract, an error for one without the other);
  `disposed` answers with an error for an object that the runner still has.
- **13**: who asks for a start is said by the request that starts (a person or the graph), not guessed from the
  count of retries. This is item 4 above.
- **14**: repair the eight weak tests it names, each so that it fails when the thing in its name is broken, and add
  a test for each path of its list "paths that no test reaches" that belongs to this step.
- **15**: the code that can no longer run in `drain.rs` and `launch.rs` goes (mind the note at finding 1), and the
  comment that speaks of a sender that waits for a reader is corrected (a sender never waits, S3).

NOT yours: findings **3 and 4** (a reader that gets another input; a producer that is removed and added again)
are changes of a running graph, slice 3. Finding **12** is in `follow` and goes to the engineer of the stores.

## Rules of the work

- Model first. A change of a model, a property or the rules page is the owner's. If the code and a model
  disagree, find which is wrong and report it with the case; never weaken a check, an expectation or a line of
  `lifecycle_differences.tsv`. If the rules give no answer, report the question with your recommendation.
- No test of a scenario that no host can reach. No adapter, no second way to do one thing. What this step makes
  dead goes in this step (the study expects about 900 lines to go); nothing is left behind `#[allow(dead_code)]`.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s2-<what> -- <command>`. If a run's wall time is more than twice its
  processor time, or a test program waits before its first test, tell `main` at once with the numbers.
- While you edit: `cargo check -p drasi-lib --tests`. Run only tests your change can reach
  (`cargo nextest run --locked -p drasi-lib --test management new_data_path` and your new file). Once at the end:
  `cargo nextest run --locked -p drasi-lib --no-fail-fast` (1,644 passed, 8 skipped before you; about 140 s),
  `cargo clippy --locked -p drasi-lib --all-targets -- -D warnings`, `cargo test --locked --doc -p drasi-lib`,
  `cargo fmt -p drasi-lib -- --check`, `make check-code-names 2>&1 | grep -c "^OK"` (prints 1),
  `python3 lib/spec/overhaul/rule_tests.py`, and the conformance record of your module as `lib/spec/AGENTS.md`
  describes it.
- If the runner lacks something you need, do not change `graph-runner/`: report the exact item.
- Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or any human-targeted document. `lib/AGENTS.md`:
  correct only a sentence that this step makes untrue.

## Report (final message, at most 30 lines)

What a host sees now for each of the seven items (state changes, answers, errors, in the words of the running
example); each finding of the review: fixed with its test, or not shown, or left with the reason; what went
(lines) and what is temporary with the slice that removes it; where slices 3 and 4 start; questions the rules did
not answer; the summary line of each final run; timer warnings. Say plainly what you could not confirm.

Budget: 240 minutes. After 120 minutes send `main` one line: which items are done.
