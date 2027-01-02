# Stage 7, step 16c, part 2: a store that fails, and what a host reads of it

STEP 7-16c-2: when `disk` fails the graph waits for it, opens its log again and goes on from what it has. `status()`
says how far `disk` is behind. It comes after 16c-1 and after part 3 of 16b, and can run beside the parts 4 and 5.
**The door is open since step 18**: the tests of the kit need it, and no host gets this branch before Gate A.

You work in `<checkout>`, which the primary names, with his environment file, as the only writer there. You commit
nothing: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. Every cargo command and every loop
of runs goes through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`, one cargo command at a time.
Written on 2027-01-01 by reading: nothing was run. A fault beside your tasks is one line in your report.

**Read first:** the rules L1 to L6, LG2, LG4, LG5, T2 and P13 (`lib/spec/rules/computation-graph.md`) and 56
(`drasilib-as-a-unit.md`); `choices.md`, "A logged graph with data", picks 5 to 7 and 9, and "The three answers that
stage 7, step 16 needs".

## What is wrong: `orders` -> `big-orders` -> `email`, the store `disk`, all three Running

| What happens | Today (read) | After the step |
|---|---|---|
| 1. One write fails: the disk is full for a minute | The runner gives every object back (`EndedBy::StoreFailed`), and nobody opens the log again. All three stay Running, the graph is Settled, `needs_fixing` is empty, and no data flows until the process ends. | Each is Pending and names `disk`. The log is opened again, and the graph goes on from what it has. |
| 2. The same while `email` starts, or while `big-orders` gets another object | The call ends with `RunnerError::StoreFailed`, which becomes the failure of the component | No component has failed |
| 3. The same while an all-or-nothing change is open | Nothing handles it | The change goes back or is finished, as in a new process (rule 56) |
| 4. A host asks `status()` | It says nothing of the store | It says how many steps `disk` is behind, or why it is not there |

## The tasks, in this order

1. **The runner says that its store has failed** (`graph-runner/src/runner.rs`, about 15 lines and one test). A new
   call, `Runner::store_has_failed().await`, ends once, with the error of `World::store_failed`, or with `Closed`; in a
   memory graph it never ends. It does not wake at each write, as `world_when` does.
2. **The graph begins again from `disk`** (`controller/data_flow/logged.rs`, `event_loop.rs`, `reconcile/execute.rs`,
   about 80 lines).
   - *It hears of it.* With a runner, `next_of_the_log` waits for task 1 too. `log_goes_on` keeps the cause in a new
     state of `ItsLog`, for which `waits_for_the_log` answers as for `Waits`. So nothing more is built.
   - *Every object goes*, in one pass of the graph's own, made as `commits` makes one: the operations under way settle,
     then each component is replaced by itself (`DesiredMutation::ReplaceComponent`). Its data stays, and its `stop` is
     told `Abort` (`Wired::was_cut` learns `EndedBy::StoreFailed`). A `stop` or `dispose` that fails holds nothing back
     here (LG4): that of a query can fail because its index is in the log that is gone.
   - *The data flow lets go of the runner* in `execute_reserved`, between the last dispose, which needs the link, and
     `commit_desired`. The runner is closed, `running` is None, the places are as at first, the log is closed and
     dropped, and `its_log` is `Waits` with the cause. Not by `DataFlow::close`: that ends the counters, and the next
     runner counts on.
   - *The log opens again* as at the start (`log_opens`), and the builds that waited come. Only the log is opened, not
     the store: in RocksDB each opening is a new handle. `AlreadyOpen` is one more try. The time between two tries grows
     (`Wait::tries`), and is short again only when the new runner has stored a write: else a disk that stays full ends
     and builds all components four times in a second.
   - Each component starts if it is to run, and goes on with its data (LG2). No failure and no count of tries from
     before is left, whatever they came from (LG4).
3. **No component fails for it** (`controller/data_flow.rs`, `controller/completion.rs`, about 40 lines). `Link::ask`,
   `Wired::rests` and `Wired::disposed` take `RunnerError::StoreFailed` as done. Each other operation that ends after
   the failure (a build, a start, new settings) asks in one place, `Operations::complete`, whether the store has failed.
   If so the graph has cut it, as `stop_after_abort` cuts one today: no failure is recorded, and the component is not
   `exhausted`.
4. **An open all-or-nothing change goes back** (56; `controller/open_change.rs`, `management/runtime/open_change.rs`,
   about 50 lines), by the way that exists: the graph tells the driver through `OpenChangeStatus::failure`, and the
   driver writes the put-back and asks for it. The pass of task 2 ends the kept and the staged objects too, so
   `puts_back` finds no object from before and builds each again (`rebuild`). A change whose end is written already is
   finished. `PutBackReason::Failed` names a component, and none has failed, so there is one more reason, `StoreFailed`,
   with the cause. I am least sure of this task: begin it when 1 to 3 pass.
5. **What a host reads** (`lib/src/status.rs`, `lib/src/lib_core/api.rs`, about 25 lines). The new name is
   `InstanceStatus::steps_behind: Option<usize>`. With the reason of task 4 it is all that is new for a host, for the
   owner's review at Gate A. It is `LineNow::not_stored` of `FlowView::line`, and None in a memory graph and while the
   log is not open. The most that it can be is the host's own `stepsBehind` (1 in the middle of a step when that is 0),
   so it is not said again. The cause stays `Problem::NeedNotMet`, with `disk` as its `part` and the error of the store
   in its text. `Problem::fix` says "change its definition" for it, which is wrong here: with a `part` and without
   `lacks` it is `Fix::ProvideResource`. Who waits for room keeps the text of part 1. In section 3 of the page, and as
   question 41:
```rust
match core.status().await?.steps_behind {
    Some(steps) => println!("disk has all but the last {steps} steps"),
    None => println!("{:?}", core.needs_fixing().await?),   // disk is not open: who waits for it, and why
}
```
6. **A start and a retry wait for the runner, and no longer than a start may take** (`is_still_starting` in
   `controller/start.rs`, about 20 lines). When the store has no room, a start of `email` waits until its limit today, a
   retry waits without one, and a start of the instance does not wait, so it can say Ok for a reader that has lost its
   place. One rule for the three: each waits for the runner, at most for the limit of a start. When only `disk` is
   missing then, the answer is Ok: the graph has taken the start ("The three answers"), and `status()` says how far
   `disk` is behind.
7. **What is left of the closed door** goes, if step 18 has left it: both permissions of the tests with their uses,
   `runs_a_logged_graph` and `has_the_ids_in_memory` (`compatibility/host.rs`). Those tests keep their configuration in
   a store that says it is persistent, as `Kept` in `management/runtime/tests/open_change/kept.rs` does.

**Not in this step:** the tests through the kit and the ignored stories (step 19); another store or `stepsBehind` in an
instance that has a configuration (refused: T4, pick 4); a model of a store that fails (the owner's list); the metrics,
which end and come back with the runner (read).

## The tests, in `controller/tests/logged/fails.rs` (new, with `Shop` and `Script::fail_write`)
| Test | What it shows |
|---|---|
| `l4_a_store_that_fails_fails_no_component` | Row 1. No event says Failed. Each waits for `disk`, with its error. Then all run, and `big-orders` counts on, also when its `dispose` failed. |
| `l4_the_graph_goes_on_from_each_write_that_fails` | Two orders, a stop, a start and new settings. Each write fails once, at 0 and at 2 steps behind: no accepted order is lost, and no count comes for two orders. |
| `lg4_no_failure_outlives_a_store_that_failed` | `email` had failed before. It runs when `disk` is back. |
| `t2_a_store_that_stays_full_is_tried_less_often` | Every write fails: the objects of `big-orders` in one minute of paused time are few. |
| `p5_a_store_that_fails_during_a_start_fails_nobody` | Row 2: in `initialize`, in `start`, and with new settings. |
| `u56_an_open_change_ends_when_the_store_fails` | Row 3: it goes back while it is prepared and while it is applied, and is finished when its end is written. |
| `l2_status_says_how_far_the_store_is_behind` | Some(2) while `hold_stored` holds, then Some(0). None while the log is not open, with the cause and `ProvideResource`. None in a memory graph. |
| `p9_a_start_is_answered_while_the_store_is_behind` | Task 6, for a start and a retry of `email` and for a start of the instance: Ok at the limit, and G9 in the answer when the store goes on before it. |
| `m1_a_host_gets_a_logged_graph` | In `lib/tests/management/graph_kind.rs`. `DrasiLib::builder()`, RocksDB, a kept configuration: it runs, ends, and the next instance counts on. |

## Done means

All tests of `-p drasi-graph-runner -p drasi-lib -p drasi-test-graph` pass, and each new one 50 times with 16 at once
(`repeat.py`). fmt; clippy of the three crates with `--all-targets -- -D warnings`; `python3 ci/check_code_names.py`;
`python3 lib/spec/conformance.py` once, with 0 known differences and 0 not allowed. 150 minutes, then stop and report.
When task 4 is not done at minute 110, leave it, finish 5 and 6, and say so. The report: the lines of each crate, the tests that failed on the old code, and each choice that
the brief did not make.
