# Plan 8.2, repairs in the engine, step 4, part b: the put-back, the guard for Failed at rest, and a shutdown that erases

STEP 8.2-engine-4b: a put-back never starts an object that had refused its settings, it ends also when a new object
cannot be stopped, and a component at rest becomes Failed only for the two causes that rule P3 has. Tests show what a
put-back does with a component that could not be built before the change.

It comes after the step 8.2-late (`plan-8-2-late-settings.md`). Its draft is `drafts/plan-8-2-repairs-engine-4.md`
(part 4b); part 4a is done. Where the two differ, this brief counts.

You work in the one checkout, `<checkout>`, branch
`main-cg`. You are the only writer of code in it. Nothing is committed: never run `git commit`, `stash`,
`checkout`, `reset`, `clean` or `worktree`, and leave every change that is not yours, also the ones of the steps
before. The primary may edit files under `lib/spec/` meanwhile: leave them.

Begin every shell command with

```sh
source <files>/overhaul-env.sh
cd <checkout>
export CARGO_BUILD_JOBS=10 NEXTEST_TEST_THREADS=10
```

Run every cargo command and every loop of runs through
`python3 lib/spec/overhaul/timed.py --label <label> -- <command>`. One cargo command at a time.

## Read first

- `lib/spec/AGENTS.md`, all of it, and `lib/spec/overhaul/plan.md`, sections 2, 3.4 and 3.7.
- The rules 17, 20, 21, 54, 55, 58, 60 and 61 in `lib/spec/rules/drasilib-as-a-unit.md`; P3, P8 and P9 in
  `lib/spec/rules/computation-graph.md`; the lines 106 and 110 of `lib/spec/rules/decisions.md`.
- `putBack` in `lib/spec/drasilib_unit.qnt` and in `lib/spec/unit_change.qnt`, with `needsNew`, `kept` and `canDiscard`;
  `TRANSITIONS` and `onlyAChangeOfAHostFailsAtRest` in `lib/spec/component_state.qnt`.
- The draft, "What is there": the five places that publish Failed. Find each function by its name.

The example: `orders` -> `big-orders` -> `email`. Short: `ctl/` is `lib/src/graph/engine/controller/`.

## Tasks

1. **A put-back builds a component anew that had refused its update.** `big-orders` has refused `liveSetting: 2` in a
   best-effort change and is Failed. An all-or-nothing change gives `big-orders` other settings and is put back.
   - *Before the apply*: today `plans_the_way_back` (`ctl/open_change.rs`) puts it into `stay`, and it stays Failed with
     the old object.
   - *After its switch*: today `complete_exchange` (`ctl/switch.rs`) brings the object that refused back, Stopped and
     with no failure, and starts it with `liveSetting: 0`, while the accepted configuration says 2 and nothing needs
     fixing. Seen in a probe on 2026-12-31.
   The rule (`putBack` of both models): it gets a new object with the settings from before the change, here 2, keeps its
   data, and starts if it is to run and the instance runs. The object that refused is never started again
   (`InstanceSlot::has_refused_one` knows it).
2. **A put-back and a failed creation** (decision 110 of `decisions.md`, which replaces the third answer of decision
   107). `email` could not be built, and only a retry is the way out. An all-or-nothing change gives `email` other
   settings, and it is put back because `big-orders` fails, by the time limit, or by a withdrawal.
   - *The change had built `email`* (rule 58: DrasiLib had begun to apply it): the object of the change goes first, and
     `email` is built again with its settings from before the change. It runs, or it fails again (CreationFailed) and waits
     for a retry. Show it for an `email` that ran with the settings of the change, and for one that failed with them too.
     By reading, the code does not do it in one case: `email` runs with the settings of the change, and the build with the
     settings from before fails again. `email` is in none of the three sets of `plans_the_way_back`, so it gets its
     settings from before as any settings, the new object cannot be built, and `email` runs on with the settings of a
     change that was put back. Repair it: nothing of such a change stays (`choices.md`, "Decision 110, the case that it
     does not name").
   - *The change had not reached `email`*: it stays CreationFailed with its failure, and the graph does not build it by
     itself. Its retry builds it with the settings from before. An own retry that the graph still had to make (P8) goes on
     with the count that it had.
3. **Places that no host reaches** (by reading: the draft, b1, b2, c and d).
   - An exchange at rest that fails before the two objects are exchanged (`advance_exchange`): the component stays at
     rest with the object that it has, and with the problem of a new object that could not be built.
   - A start that cannot be launched (`decide_start_members`): the component passes through Starting and Stopping.
   - A cut `Reconfigure` that damaged an object at rest comes through `publish_failed_at_rest`.
   - A `stop` that returned with a late failure: nothing changes.
4. **A resource or a component type whose destructor panics when a change drops it** (`retire!` in
   `ctl/reconcile/commit.rs`, `complete_retirement` in `ctl/operations.rs`). The components of the change stay as they
   are. The panic is a clean-up that failed: it is logged, and nobody is Failed or damaged for it.
5. **A setting that the shutdown cuts at rest** (`cleanup` in `ctl/shutdown.rs`, two places). The component goes from
   Stopped or Blocked to Failed through `publish_failed_at_rest`.
6. **The guard.** In every build with `test` or `test-support`, a publication that takes a component from Stopped or
   Blocked to Failed and does not come from `publish_failed_at_rest` makes the test that runs it fail, also when that
   test looks at nothing, and names the component. It sits in `GraphInspector::publish` (`lib/src/graph/inspection.rs`),
   beside `record_published`, which has both states. A panic alone is not enough, because the run of the controller
   catches it (`GraphRun::poll`): choose a way that a caught panic cannot hide, and report it.

7. **A put-back that never ends** (found in 8.2-answers, ran). An all-or-nothing change gives `big-orders` a new object.
   The object panics at its `start`, and the `stop` after that fails for good. The change is put back, and the status
   stays Changing without an end, until somebody retries `big-orders`. In the model the put-back ends the change in the
   same step (`putBack` in `lib/spec/unit_change.qnt`), and the graph is Changing only while it has a step of its own to
   take (P12). Here only a person can go on. So the change ends as put back, the graph is Settled, and `needs_fixing`
   names the clean-up of `big-orders` with the fix Retry. After that retry the object from before the change comes back,
   with the settings from before, and starts if it is to run. Today `has_settled_after_the_put_back` (`ctl/open_change.rs`)
   waits until `come_back` is empty. Look at what reads `come_back` after the change has ended, and at a new change that
   comes before the retry. The same when the `stop` is cut at its time limit.

8. **A shutdown erases what was removed** (decision 111, its first answer: "the component is still told to erase its data").
   `big-orders` is removed, its `stop` fails for good, and the host shuts the instance down. Read on 2026-12-31:
   `cleanup` in `ctl/shutdown.rs` takes the reason of the `dispose` from `lease.retirement`, and `ctl/launch.rs` notes that
   only when a `dispose` begins. So after a failed `stop` the component is disposed with `Keep`, and its data stays in a
   store that outlives the process. When it was the `dispose` that failed, the code is right. The rule: each component whose
   removal was accepted is told `Erase` at a shutdown, whichever part of its clean-up had failed, also when no pass has begun
   the removal yet. A removal that an open all-or-nothing change holds back is none: that component keeps its data.

9. **A component that failed in an open change and then gets another sender** (found in 8.2-open, ran). `big-orders` is
   Blocked. An earlier change that gives it another sender waits for a clean-up. An all-or-nothing change comes meanwhile,
   the first start of `big-orders` fails in it, and it is put back: `big-orders` stays Failed, which is right. Then the
   earlier change is carried out, and `big-orders` stays Failed with the new sender. Another set of connections is another
   definition for it (K2), so it gets a new object and begins again without the old failure (`needsNew`, U4).

10. **The last object of a component that leaves erases its data** (finding 32 of the wider random runs, P10). `big-orders`
   gets a new object beside the old one, and is removed before the old one has gone. The first object to go is told
   `Erase` and the last one `Keep` (`staged.rs`, near 722, always says `Keep`), so its data can stay. The rule: when the
   component leaves the graph, the object that is disposed last is told `Erase`; one that another object of the component
   replaced is told `Keep`. The test: `p10_the_last_object_of_a_component_that_leaves_erases_its_data` in the findings of the
   random runs. Look too at an all-or-nothing change that is applied and then removes the component, and at a shutdown.

11. **Nothing is read of an object after its `dispose`** (finding 34, P3; once in 229 runs of `curbside_pickup` with
   snapshots, seed 17; no test yet). An object has given its starting data as a stream, and the graph reads that stream to
   its end after the `dispose` of the object has begun. By rule P3 the object is asked for nothing after that. Look at who
   holds the stream of a load when its component stops, is replaced or leaves, and make the order with the gates of the
   scripts.

One difference stays as it is and is listed (`choices.md`, "The put-back and the guard for Failed at rest", pick 3): an
update that was not built before the change, when the change is switched and put back.

You may change: `lib/src/graph/engine/controller/`, `lib/src/graph/inspection.rs`,
`lib/src/graph/component/lifecycle/model.rs`, `lib/src/management/runtime/`, tests under `lib/tests/management/`, the
lines of `lib/AGENTS.md` that your change makes untrue ("a put-back switches back to it without a build …" and
"`publish_failed_at_rest` […] is the one function …": name the guard), and `lib/spec/overhaul/deleted-tests.tsv`.
Nothing else, and never a model or a rules page. No new setting and no new public name.

## Tests

Each fails before your change, or the report says why it passes. The kits: `Shop` in `ctl/tests/open_change.rs`, and
`Scripts` with `lib/tests/support/scripted_instance.rs`.

- In the controller: `u5_a_put_back_replaces_an_object_that_refused_its_update` (one that is to run, and one that is
  not); `u5_a_refused_object_does_not_come_back_from_a_switch`;
  `p3_a_setting_that_the_shutdown_cuts_fails_at_rest_directly` (Stopped and Blocked);
  `p3_the_guard_refuses_another_way_to_failed_at_rest` (it must fail without the guard).
- Through the public API, in `lib/tests/management/unit_change.rs`:
  `u5_a_withdrawal_replaces_an_object_that_refused_its_update`;
  `u5_a_put_back_builds_a_component_again_that_the_change_had_built`, for a component that ran with the settings of the
  change and for one that failed with them too, and the retry after that;
  `u5_a_put_back_leaves_a_failed_creation_alone_that_the_change_had_not_reached`, and its retry;
  `u5_p12_a_put_back_ends_when_the_new_object_cannot_be_stopped`, for a `stop` that fails for good and for one that is
  cut at its time limit, with the retry after it, and with another change before the retry.
- Through the public API, where the tests of the shutdown are: `p14_a_shutdown_erases_what_was_removed`, for a `stop` that
  had failed for good, for a `dispose` that had, and for a removal that no pass has begun; and the component that an open
  change was to remove is told `Keep`.
- These pass unchanged: `u6_an_object_that_had_failed_comes_back_without_its_failure`,
  `u6_a_damaged_object_comes_back_failed`.
- The ignored tests `u5_a_put_back_builds_a_component_anew_after_its_failed_update` and
  `u5_a_put_back_builds_a_component_again_after_its_failed_creation` of `lib/tests/management/unit_replay.rs`: run them,
  and say what they say. Do not change the replay: its rows go with a step of their own.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings` | no warning |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast` | all pass |
| `new-tests` | each new or changed test 20 times (`--stress-count 20`) | all pass |
| `random-wide` | `stress.py` (in `lib/spec/overhaul/`) with 4 runs, 4 at once, 50 scripts, from the seeds 1000, 1050, 1100, 1150, 1200 and 1250, for each of the seven graphs | 0 failed |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |

Stop and report when you meet a choice that the rules do not settle, a test that you would have to weaken, or a
warning of `timed.py`. Stop after 120 minutes of wall time and report where you are.

## The report

```text
STEP 8.2-engine-4b: done | not done | blocked
Changed: <files, lines added and removed>
Oracle: <each command, and the runner's summary line>
Tests: <new and changed, each with what it shows, and that it failed before>
The guard: <how it fails a test that looks at nothing, and how you showed it>
Not done / Not confirmed: <…>
For the primary: <choices, each with the example and what you would pick>
Found and not fixed: <…>
```
