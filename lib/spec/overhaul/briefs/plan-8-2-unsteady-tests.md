# Plan 8.2: four tests that fail now and then

STEP 8.2-unsteady: four tests that fail under load do not any more, for a reason that is shown.

It comes after the step 8.2-seeds (`plan-8-2-seeds-231-252.md`). An intermittent failure is a bug (root
`AGENTS.md`): here each one can spoil the check of every later step.

You work in the one checkout, `<checkout>`, branch
`main-cg`. You are the only writer of code in it. Nothing is committed: never run `git commit`, `stash`,
`checkout`, `reset`, `clean` or `worktree`, and leave every change that is not yours, also the ones of the step
before. The primary may edit files under `lib/spec/` meanwhile: leave them.

Begin every shell command with

```sh
source <files>/overhaul-env.sh
cd <checkout>
export CARGO_BUILD_JOBS=6 NEXTEST_TEST_THREADS=6
```

Run every cargo command through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`. One cargo
command at a time. To run one test of a built program many times at once:

```sh
F=<files>
KEEP=/tmp/<name> python3 $F/repeat.py target/overhaul <program> <test> <runs> <at once> [folder of the crate]
```

`<program>` is `drasi_lib` for the unit tests, `management` or `random_runs`. It says how many failed, and `KEEP`
keeps the output of the first three of each kind. A name that no test has counts as failed.

## Read first

- `lib/spec/AGENTS.md`, all of it, and `lib/spec/overhaul/plan.md`, sections 3.4 and 3.7.

## The four tests

**1, 2 and 3.** `management::runtime::tests::open_change::applied::u5_a_change_with_a_lost_acceptance_is_prepared` and
`…::u5_a_start_during_an_apply_removes_nothing` (`lib/src/management/runtime/tests/open_change/applied.rs`): each
fails about 55 of 800 runs with 24 at once, always with "the change did not end", and never alone. The failure comes
about 5 milliseconds of real time after the change began, so the limit of `in_time` has passed on tokio's paused
clock and not in the world. `settled::p12_p8_a_removal_ends_the_update_of_its_component`
(`lib/tests/management/settled.rs`, new in 8.2-seeds) fails 6 of 400 runs with 24 at once, with "the retry did not
end". The thirteen other new tests of that file on the paused clock pass 400 of 400, and none of them waits for the end
of a removal while it runs.

By reading, not shown: all three remove a component. A removal waits for the thread that keeps the
component logs (`remove_history` in `lib/src/observability/log_runtime.rs`; the thread is `drasi-log-worker`).
Tokio's paused clock stands still while a task of `spawn_blocking` runs, but it does not know this thread: when
every task waits, it moves to the next timer, and that is the limit of the test. Show whether this is the cause.

**4.** `whole_change_while_data_flows::g9_a_start_by_the_graph_after_a_put_back_ends_no_error`
(`lib/tests/management/whole_change_while_data_flows.rs`): 6 of 800 runs with 8 at once, 15 of 800 with 24. It
counts the lines "ends the error" of the log at once (`now_or_never` in `ends_of_the_error`). The line is written
when the controller next looks at the flow, a moment after the graph has come to rest, and it goes through the
thread of the logs. In the output of a failed run the line is there.

## Tasks

1. Show the cause of 1, 2 and 3. Then repair it where it is: in the kit of the tests, if the paused clock is the cause.
   Other tests on the paused clock can remove a component too (577 tests have `start_paused`; those of
   `graph-runner/` have no log thread), so prefer a repair in one place that they all use over one in three tests.
   A test must still fail when the graph hangs, in seconds and not after the limit of nextest. The assertion that
   `began.elapsed() < MINUTE` in the first test is on the paused clock: it must stay true for the reason that the
   test gives, and not by luck.
2. Test 4 waits for the line after the start of the person. The count of 0 before it must stay a true check: say in
   the report how you know that no such line can still be on its way there. `log_now` in
   `lib/tests/management/failures_and_ends.rs` and `lines` in `lib/tests/management/component_log.rs` read the log at
   once in the same way: find out whether their tests can fail for the same reason, and repair them if so.
   `ComponentLogRuntime::flush` tells when the thread has written what it was given before.
3. If one of the causes is in DrasiLib and not in a test, stop and report it.

Never: a longer time, a retry, a smaller number of runs at once, `#[ignore]`, or an assertion that says less.

You may change: tests under `lib/tests/management/` and `lib/src/management/runtime/tests/`, `lib/tests/support*`,
`components/scripted/`, and `lib/spec/overhaul/deleted-tests.tsv`. A change of `lib/src/observability/` only behind
`#[cfg(test)]` or the feature `test-support`, and only if there is no other way: say why. Nothing else.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-scripted-components -p drasi-test-graph --all-targets -- -D warnings` | no warning |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-scripted-components -p drasi-test-graph --no-fail-fast` | all pass |
| `repeat` | `repeat.py`: each of the four tests, and each other test that you changed, 1,600 runs with 24 at once | 0 failed |
| `load-sweep` | `NEXTEST_TEST_THREADS=36 cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast`, five times | all pass, except `findings::p5_a_start_while_the_sender_leaves_ends_in_blocked`, which has another cause and is the next step |

A new failure in the load sweep is a finding: report it with its text and how often it comes. Repair it only if it
has one of the causes of this step.

Stop and report when you meet a choice that the rules do not settle, a test that you would have to weaken, or a
warning of `timed.py`. Stop after 60 minutes of wall time and report where you are.

## The report

```text
STEP 8.2-unsteady: done | not done | blocked
The cause of each: <the place in the code, and how you showed it>
Changed: <files, lines added and removed>
Oracle: <each command, and the runner's summary line>
Tests: <changed, each with what it shows, and what it still fails for>
Not done / Not confirmed: <…>
For the primary: <choices, each with the example and what you would pick>
Found and not fixed: <…>
```
