# Plan 8.2: a request that gets no answer

STEP 8.2-answers: a start or a retry of a person that meets the removal of a sender, or a clean-up that fails, gets
its answer, a start does not say Running for a component that has failed, and the graph comes to the state that the
rules give. Two checks of the kit are made right.

It comes after the step 8.2-unsteady (`plan-8-2-unsteady-tests.md`).

You work in the one checkout, `<checkout>`, branch
`main-cg`. You are the only writer of code in it. Nothing is committed: never run `git commit`, `stash`,
`checkout`, `reset`, `clean` or `worktree`, and leave every change that is not yours, also the ones of the steps
before. The primary may edit files under `lib/spec/` meanwhile: leave them.

Begin every shell command with

```sh
source <files>/overhaul-env.sh
cd <checkout>
export CARGO_BUILD_JOBS=6 NEXTEST_TEST_THREADS=6
```

Run every cargo command and every loop of runs through
`python3 lib/spec/overhaul/timed.py --label <label> -- <command>`. One cargo command at a time. `repeat.py` and
`stress.py` are in `lib/spec/overhaul/`; the first lines of each say how they are called. `LIMIT=60`
ends a run of `repeat.py` that hangs, and `KEEP=<name>` keeps the output of the first three of each kind.

## Read first

- `lib/spec/AGENTS.md`, all of it, and `lib/spec/overhaul/plan.md`, sections 2, 3.4 and 3.7.
- The rules P3, P5, P8, P9, P12, P13, G9 and UF5 in `lib/spec/rules/computation-graph.md`.
- `lostInput`, `settle`, `requestStart` and `requestStartAgain` in `lib/spec/component_state.qnt`; `needsNew`,
  `swapDue`, `switchedNode`, `switchSettled`, `discardDue` and `busy` in `lib/spec/unit_change.qnt`.

The example: `orders` -> `big-orders` -> `email`.

## The cases

**A. A start while the sender leaves.** `findings::p5_a_start_while_the_sender_leaves_ends_in_blocked` in the random
runs fails 32 of 240 runs with 24 at once. The first start of `big-orders` has failed; a change removes `orders`; a
person starts `big-orders` in the same moment.
- In 31 runs `big-orders` is Running when `settled()` has returned, although `orders` has left or is on its way out.
  P5: each reader of a sender that leaves is stopped and is Blocked, from the moment the removal begins.
- In one run nothing answers any more. The log says "`big-orders` is started again after its failure", and one
  millisecond later "`big-orders` waits for `orders`, which is not in the graph". Then the run hangs, in the start
  request or in `settled()`.

Find out which of the two promises is broken in the first form: the state is wrong for good, or `settled()` returns
before the removal is carried out (P12). By P5 and P9 the start is accepted as long as it meets a state in which it
is valid: then `big-orders` is to run, it is Blocked with `orders` as the cause, and the request has an answer.

**B. A retry whose new object cannot be stopped.** Seed 1079 of `g7_c2_random_runs_with_real_queries` fails each
time: "P12: no answer within 10s: the retry of `my-postgres`". What happens, from the log: `my-postgres` is Failed;
a change gives it a live setting, so it needs a new object, and that cannot be built; a person retries; the new
object is built and takes the place of the old one; its start panics; the `stop` after it fails for good. Now only a
person can go on. By reading, not shown: the old object waits until the switch is settled (`discardDue`,
`switchSettled`), which it is not in Stopping. `OldObject::is_under_way` (`controller/switch.rs`) is true all the
same, so `new_object_settles` (`controller/graph_control.rs`) never returns, and `is_changing`
(`lib_core/api/state.rs`) says that the graph is Changing. `switch_goes_on` asks for `stop_failed` in the same place.
The rule: the retry is answered with the failure, the graph is Settled, `needs_fixing` names the clean-up with the
fix Retry, and after the next retry the old object goes. Look at the answers of a retry of a new object as a whole:
when the start of the new object fails, the retry must not say Ok.

**C. The kit forgets a setting that is still owed.** Seed 1256 of the same graph fails each time: "S3, S5, G9:
`log-reaction` was too slow, nobody started it: Some(Running)". The shortest script: the switch of `log-reaction`
goes off; its next build fails for good; pushes; `log-reaction` loses its place; a setting that loses its data (the
build fails, and it goes on as it was); rest; a live setting. The second change builds the object with both settings.
It loses the data, so it begins again, and that ends the error (UF5, `needsNew`): the graph is right. The kit looks
only at the edits since the last rest. It must remember an edit whose object could not be built until a change or a
retry has brought it. Check your reading of the graph before you change the kit.

**D. A check that is too weak.** `a_slow_reader_stays_failed` in `checks.rs` allows Stopped with an input that has no
position, after a live setting of a component that is not to run. A new object that has not begun has no position
either, so a graph that forgets the lost place passes. What the rule says can be seen later: the next start of a
person ends in the error, and the start after it begins again (UF5, G9). Make the kit remember such a component and
check that at its next start.

**E. A start that says Running, and the component has failed.** `big-orders` lost its place while it was stopped. The
documentation of `DrasiLib::start_component` and rule G9 say that its next start ends with that failure. On a runtime
with four threads the answer is `Running` in 1,002 of 1,600 runs (shown by the engineer of 8.2-unsteady with
`s3_g9_a_stopped_reader_that_loses_its_place_is_in_the_log` of `lib/tests/management/component_log.rs`; on one thread
it is 0 of 1,600). By reading, not shown: `ComponentHandle::wait` (`lib/src/graph/engine/addition.rs`) takes the first
publication in which the component has started, and the failure comes with a later one. `FlowView::has_followed` is the
sign that the flow has seen a state. Look whether A has the same cause: there too a component is Running for a moment
in which it should not be.

## Tasks

1. A test for A that does not depend on luck: hold a hook, so that the start meets the removal at each of its steps
   (before the graph has the change, while `orders` stops, while it is disposed, after it has left). Each says what
   `big-orders` is at the next rest and that the start was answered. Then the repair.
2. A test for B through the public API with the scripted components, then the repair. The cases beside it: the start
   of the new object fails for good and its `stop` succeeds; the retry after the clean-up.
3. A test for E on four threads, then the repair. The answer of a start and of a retry says what the request came to,
   also when the runner refuses the start.
4. C and D in the kit.

You may change: files under `lib/src/graph/engine/controller/` and `lib/src/management/runtime/`,
`lib/src/graph/runtime.rs`, `lib/src/graph/engine/addition.rs`, `lib/src/lib_core/api.rs` and `api/`, tests under `lib/tests/management/`, the files of
the random runs, a line of `lib/AGENTS.md` that your change makes untrue, and
`lib/spec/overhaul/deleted-tests.tsv`. Nothing else, and never a model or a rules page. No new setting and no new
public name.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings` | no warning |
| `lib-tests` | `cargo nextest run --locked -p drasi-lib --no-fail-fast` | all pass |
| `test-graph` | `cargo nextest run --locked -p drasi-test-graph --no-fail-fast` | all pass |
| `new-tests` | each new or changed test 20 times (`--stress-count 20`) | all pass |
| `repeat` | `LIMIT=60 repeat.py`: the test `p5_…` of A, 2,000 runs, and the new tests of A, B and E, 800 runs each, with 24 at once | 0 failed, none hung |
| `random-stress` | `stress.py`: the seeds 1079 and 1256 of `g7_c2_random_runs_with_real_queries`, 20 runs each; the seed 231 of `g7_s3_c2_random_runs_of_curbside_pickup`, 500 runs; the seed 252 of `g7_s3_c2_random_runs_of_high_risk_containers`, 60 runs | 0 failed |
| `random-wide` | `stress.py` with 4 runs, 4 at once, 50 scripts, from the seeds 1000, 1050, 1100, 1150, 1200 and 1250, for each of the seven graphs | only the seed 1010 fails ("P9: stop of `pod-containers`, which is not in the graph"): it has its own step |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |

Stop and report when you meet a choice that the rules do not settle, a test that you would have to weaken, or a
warning of `timed.py`. Stop after 90 minutes of wall time and report where you are.

## The report

```text
STEP 8.2-answers: done | not done | blocked
The cause of A, B and E: <the place in the code, and how you showed it>
Changed: <files, lines added and removed>
Oracle: <each command, and the runner's summary line>
Tests: <new and changed, each with what it shows, and that it failed before>
Not done / Not confirmed: <…>
For the primary: <choices, each with the example and what you would pick>
Found and not fixed: <…>
```
