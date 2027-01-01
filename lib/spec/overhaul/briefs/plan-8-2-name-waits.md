# Plan 8.2: only the component whose name is taken waits

STEP 8.2-name: a removal whose clean-up failed for good holds back the new component that wants its name, and
nothing else of the change. A component that comes back before it could leave has a way on.

It has three parts. Do only the part that you are given:
- **part 1**: the tasks 1 to 5, best effort: only the component whose name is taken waits, and the kit. Done;
- **part 2a**: the task 6: a component that comes back with its own ID, and an accepted change that is lost;
- **part 2b**: the tasks 7 to 11: a fix that the graph refuses, the same name in an all-or-nothing change, a snapshot
  that nobody tied to a revision, a graph that says too early that it is at rest, and a start that waits without a cause. The same engineer does `decision-107-code.md` after it, because both change the same
  functions.

The parts 2a and 2b run beside each other, each in a copy of its own, on top of part 1. The texts are merged later. 2a
has `controller/{launch, data_flow}.rs`, `reconcile/realize.rs` and, in the management, `driver.rs` and
`update_planning.rs`. 2b has `lib/src/graph/runtime.rs`, `lib/src/lib_core/`, `controller/{handle_requests, open_change}.rs`
and `prepare.rs`. In the files of the other part change only the lines that your tasks need, and move and rename nothing.

It comes after the steps 8.2-answers and 8.2-open (`plan-8-2-answers.md`, `plan-8-2-open-change-and-removal.md`) and
after part 1 of `decision-109-code.md`, whose tests hold what a removal does today.

You work in the one checkout, `<checkout>`, branch
`main-cg`. You are the only writer of code in it. Nothing is committed: never run `git commit`, `stash`,
`checkout`, `reset`, `clean` or `worktree`, and leave every change that is not yours, also the ones of the
step before. The primary may edit files under `lib/spec/` meanwhile: leave them.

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
- The rules P5, P8, P12, P13, T2, T3 and W3 in `lib/spec/rules/computation-graph.md`, and the rules 13, 16, 17
  and 19 in `lib/spec/rules/drasilib-as-a-unit.md`.
- `canAdmit`, `canRetire` and `updateDue` in `lib/spec/unit_change.qnt`: each looks at its own component only.
- `lib/src/graph/engine/controller/reconcile/kept.rs`, the head and `keeps_removals`.

## The case

`orders` -> `big-orders` -> `email`. A change removes `email`, and its `stop` fails for good. The removal is
kept until a person asks for a retry: `email` stays Stopping, and `needs_fixing` names it with `CleanUpFailed`
and the fix `Retry`. Then a change adds another `email` and gives `big-orders` a new setting.

**Today** the whole change waits: `big-orders` keeps its old setting until somebody retries `email`. Every
later change waits too, whatever it is about, because each later change has the new `email` in it. One stuck
clean-up stops all changes of the graph.

**The rule.** Best effort is carried out one component at a time, and a component that cannot get there is left
waiting with its cause (rule 19 of the unit). A removal is never refused and holds nothing back (T3; the head of
`kept.rs`). So `big-orders` gets its setting at once. Only the new `email` waits, because its name is not free:
the old `email` is still in the graph, and its cause names the fix. When the old one has left, the new one is
added and starts.

The models leave this case out: they never send a definition that adds a component whose old one is still in
the graph (`sendable` in `drasilib_unit.qnt`, the guard of `apply` in `unit_change.qnt`). The rule in words
decides it. An earlier choice of the primary said that the whole change waits, "because that is what the engine
does". That reason does not count against rule 19, and the choice is withdrawn.

## What is there (read, not run)

- `Command::ReconcileComponents` in `lib/src/graph/engine/controller/event_loop.rs`: `keeps_removals` puts the
  kept ones into the target; then `if kept.iter().any(|id| target.gives_its_name_again(id)) { return
  Ok(Next::Waits); }`. `Next::Waits` answers with `ReconciliationReport::waits`, which did not commit.
- `gives_its_name_again` in `lib/src/graph/engine/topology.rs`: another component of the target has the name.
- `Driver::realize` in `lib/src/management/runtime/driver.rs`: a report that waits for a clean-up sets
  `waits_for_a_clean_up` in the status and ends the pass, so nothing after it runs (`finish_ready_updates`,
  `finish_directives`).
- `status_of` and `DrasiLib::settled` in `lib/src/lib_core/api.rs` read `waits_for_a_clean_up`.
- The tests that hold today's behaviour: `p12_a_change_that_waits_for_a_name_holds_an_update_back`,
  `t3_an_added_component_waits_for_the_name_of_a_kept_removal` and
  `t3_a_name_is_free_when_the_component_has_left` in `lib/tests/management/until_its_way_out.rs`, and
  `t3_a_later_change_adds_a_component_again_whose_removal_is_kept` in the `findings.rs` of the random runs.

## Tasks

1. **Tests first.** Turn `p12_a_change_that_waits_for_a_name_holds_an_update_back` into a test of the rule, with
   a name that says it (`u4_a_change_goes_on_while_a_new_component_waits_for_its_name`), and add its line to
   `lib/spec/overhaul/deleted-tests.tsv`. After the change `big-orders` has its new setting and `email` is still
   the old one. Add tests for: a later change of another component, and a later removal of another component,
   while the name is taken; a reader of the component that waits (the removal of `big-orders` is kept, and a
   change adds another `big-orders`: `email` reads the new one, so its sender is not in the graph, and it is
   Blocked with a cause; after the retry both run); the same in one full definition that gives the name
   `big-orders` to another kind with one more OUT port, while `email` runs: `email` finishes what it had got, is
   told `Drain`, is Blocked and gets nothing more until the name is free (today it runs on with its old object,
   because its new definition names a component that the graph takes for present: `loses` in
   `controller/reconcile/preview.rs`; its old object gets no second `start`); two names taken at once, freed one
   after the other. Each must fail before your change, or say in the report why it passes.
2. **The change goes on.** The graph takes the change without the new components whose names are taken. A reader
   of such a component waits as for any sender that is not in the graph (T2, P5). When the old one has left, the
   graph adds the new one, without another request of a host.
   Two findings of the wider random runs belong here. Each has ignored tests in
   `components/test-graph/tests/random_runs/findings/snapshots.rs`; take the `#[ignore]` off.
   - *24: no change is carried out any more.* Another `big-orders` waits for its name. One change adds `returns`, and a
     later one removes it before it came. Every later change is accepted and never carried out (`prepare.rs` puts
     `returns` into `pending_deprovision`, and only what the graph removed is taken out of it again). The step 8.2-open
     may have repaired it: the test says so.
   - *27: the graph never settles* (P12, P8). A removal fails for good in the change that gives its name to another
     component. The other removals of that change stay where they are: one that is disposed never leaves, and a `stop`
     that can pass is not tried again. A removal holds nothing back (T3), so each of them goes on by itself.
     A worse form of it (2027-01-01): while the change waits for the name, no other component whose failure can pass is
     started again, and the graph never settles. One stuck removal stops self-healing everywhere.
3. **What a host reads.** `needs_fixing` names the clean-up of the old one, and that is the cause of the wait.
   `applied_revision` stays none until every component of the change is in the graph, and `change` is Settled
   while only a person can go on (P12): both as today. An update of another component is confirmed as in every
   other change.
4. **The random runs.** In `frees_the_names` each component that waits for its name has a cause of its own now:
   the kept removal of the component before it. Make the check say that, so that a component that waits for
   another one's name is a finding again.

5. **A kept removal is still in the graph** (the kit is wrong). The seed 414 of
   `g7_s3_c2_random_runs_of_building_comfort` failed each time (since 8.2-answers it passes, and nobody looked why): "P9: stop of `dashboard`, which is not in the graph:
   None". The shortest script: the next `stop` of `dashboard` fails for good; a change removes `dashboard`; rest;
   stop `dashboard`. Its removal is kept, so the component is in the graph, and the request reaches it: `stop` is
   called again (`requestCleanupAgain` in `component_state.qnt`). `is_there` in `run.rs` says that it has left. It
   says so only when `needs_fixing` does not name its clean-up. The seed 1010 of
   `g7_s3_c2_random_runs_of_high_risk_containers` and of `c5_random_runs_with_a_window` fails each time with the
   same words about `pod-containers`.

6. **A component that comes back with its own ID.** A change removes a component, and `apply_snapshot` brings it back,
   with the same ID, before it could leave. Since 8.2-answers that undoes the removal, and its readers start again
   (`Operations::stay`). Two cases are still wrong; show each with a test first.
   - *Its settings.* `big-orders` is in a long step and still has to get `liveSetting: 1`; a snapshot of this
     configuration is saved. The removal of `big-orders` ends that update. Its `stop` fails for good, so its removal is
     kept, and then the snapshot brings it back. By reading: the accepted configuration did not have it, so the planner
     plans no update (`lib/src/management/runtime/update_planning.rs`), and the node in the graph says `liveSetting: 1`
     already, so the graph sees no difference. After the retry of the `stop`, `big-orders` runs with `liveSetting: 0`, and
     nothing says so. The rule: it goes on with its object and its data, and it has the accepted settings when it runs, so
     the update that the removal had ended is due again (`updateDue` in `unit_change.qnt`).
   - *Its `dispose` has begun.* The `dispose` of `orders` fails for good, so the removal is kept, and then the snapshot
     brings `orders` back. `reconcile/realize.rs` sets it to Created although its `dispose` has begun, so it is published as
     Failed, and each retry and each start ends with "component is not initialized for activation". Only a removal and a
     new addition help. The rule (P8, P13): it stays in Disposing and waits for the retry, which calls `dispose` again;
     then it is built with the accepted settings. It begins again, because that `dispose` was told to erase its data.
     The same after a `dispose` that failed so that it can pass, after one that panicked, and when a `.replace(..)`
     comes before the retry: today no retry calls `dispose` again (`controller/launch.rs`, about 693). 216 of 1,300
     scripts of the wider random runs end here. Without the repair the component goes from Disposing to Failed, which the
     model does not allow, and `conformance.py` says so.
   - *Its switch and whether it is to run.* A component that really left and comes back keeps the switch as the user set it
     (`theSwitchIsTheUsers` in `graph_flow.qnt`), and is to run as its entry says (`requestAdd` in `component_state.qnt`).
     One that never left, because the removal was undone first, keeps both. In the code `orders` and `big-orders` keep
     their switch, because a reader holds their place, and `email`, which nobody reads, comes back with it on (finding 31,
     16 of 16 tries; also when another component had the name meanwhile). That is the line in `Places::has_again`
     (`controller/data_flow.rs`): it goes. The test: `g3_a_component_that_nobody_reads_is_back_with_its_switch`.
   - *An accepted change is lost* (finding 33, the gravest of the random runs). "revision 3 could not be applied:
     observation or command targets an obsolete component generation or operation". The error stays and the change is never
     carried out. It needs a `stop` that fails so that it can pass, the removal of that component, a push, the snapshot that
     brings it back with its ID, and another push. By reading: the pass looks at the component, its `stop` ends or is called
     again meanwhile, and the command that the pass then sends is for the operation from before; `not_followed`
     (`driver.rs`, about 1194) only notes the error, and nobody plans again. In an all-or-nothing change the same errors
     count as too early (`is_only_early`). The seed 3601 showed `StalePreview` once, which is the same kind. That is no
     failure of the change: the pass looks again and goes on (rule 19, P12). To see it:
     `stress.py <out> 120 16 3235 u8_p5_random_runs_with_snapshots_of_building_comfort 9 1` says `33: n` (13 of 120).
     Find each place where such an answer can end a pass or a change, and make the order of events in a test with the gates
     of the scripts, so that it fails each time. Take care that a pass that looks again cannot do so for ever.
   - *26: `set_flow` says "has left the graph"* for a component that a snapshot brought back and whose creation then
     failed (G3). The switch is the user's and can be set in every state.
   - *A restart comes although the change was taken back* (by reading, 2027-01-01). `audit` is to get a name that is taken and
     a sender that is absent, and it waits. Then a change takes both back. The later change does not replace the directive of
     the first, so `audit` is stopped and started for nothing (`update_planning.rs`, about 440 to 452). The restart is carried
     out only when the component still waits for a part.
   - *The error of an earlier pass answers a new request* (by reading, 2027-01-01). A pass was interrupted and ended with an
     error. The next request begins with `settle_realization` (`driver.rs`), which gives it that error; `commit_prepared`,
     `preview` and `resolve_for_start` call it. By T1 a request is refused only for what it says itself. The error belongs to
     the pass: the log and the status have it, and the graph looks again. The step before found the same with the
     confirmation of an update (`refresh_committed`, the seed 1577), and repaired it.
   When these are repaired, the seven random runs with snapshots lose their `#[ignore]` (`random_runs/main.rs`), and no
   script of them ends at this task.

7. **A fix that the graph refuses** (found in 8.2-answers, ran). `orders` uses the identity provider `corp`. A change
   removes `orders`; its object is disposed, and then `corp` cannot be closed. `orders` stays Disposing, and
   `needs_fixing` names it with `CleanUpFailed` and the fix `Retry`. But `retry_component("orders")` is refused:
   `retry_component` in `lib/src/graph/runtime.rs` asks only for a failed clean-up of the component itself, and then
   asks for a start. P13: each problem names the request that fixes it, and that request is valid. So the retry calls
   the clean-up of the resource again, as the next pass of the graph does. It ends in the failure when that one fails
   again; when it succeeds, `orders` has left the graph. The kit for it is in `lib/tests/management/answers.rs`
   (`Identity` and `Host`). Look at each other place where `needs_fixing` names `Retry` for a component whose own
   clean-up has not failed (`held_by_clean_up` in `lib/src/lib_core/api/state.rs`).

8. **The same in an all-or-nothing change.** Today a change that adds `orders` with a new ID, while the old `orders` is
   still leaving, is put back at once for a duplicate name. By unit rule 33 only a failure puts a change back, and a wait
   does not. So the change stays open: nothing of it reaches the running graph, the cause is the clean-up of the old
   `orders` with its fix, and when that has left, the change goes on. Its time limit and a withdrawal end it as every open
   change. Turn the test that holds today's behaviour. (An earlier form of this brief said to leave it as it is; that did
   not count against the rule.)
   A resource is the same case (by reading, the review of 8.2-open): an earlier change gives `corp` another recipe and
   waits for a clean-up; an all-or-nothing change of `email`, which uses `corp`, comes meanwhile and is put back at once
   as failed (`open` in `controller/open_change.rs`). It waits until the earlier change is carried out.
   One case is different, because the component that has the name is not leaving: an all-or-nothing `apply_snapshot` of a
   snapshot in which `orders` has another ID than the `orders` of now. The old one would leave last and the new one come
   first, so two would have the name. It is accepted today and put back at once. It is refused before the acceptance, as
   another kind under one name is (`choices.md`, "Another kind under one name is refused in an all-or-nothing change").

9. **A snapshot is not refused for a revision that nobody named** (by reading). A host calls `apply_snapshot("before-sale")`
   and names no revision. `DrasiLib::carry_out` (`lib/src/lib_core/api.rs`) reads the revision of now and sends it along as
   the expected one. When another change comes in between, for example the put-back of an open change, the host gets
   `RevisionConflict`. By unit rule 11 only a request that names a revision is refused for one. A snapshot gives the whole
   configuration, so it needs none: without `.expected_revision(..)` nothing is compared. An update of one entry
   (`update_component`) is another case, because the program edits what it has read: leave it, and say in the report what its
   documentation says.

10. **The graph says that it is at rest while a bootstrap provider still starts** (found in the corrections of 8.2-engine-3b,
   2027-01-01, ran; P12). `graph_state` in `lib/src/lib_core/api/state.rs` looks at the public names only, and a provider has
   none. So `settled()` and `core.idle()` come back while `history`, from which `big-orders` loads, is in its `start`, and a
   test that goes on at that moment meets a graph that still works. The graph is at rest when nothing in it has a step of
   its own left, and a provider and a resource count as every other component. Look for each other place that leaves them
   out.
11. **A start that waits says for what** (found in 8.2-quick-updates, ran; P13). While the store of a new object opens slowly,
   `start_component("big-orders")` answers `Waiting([])`: it waits, and names nothing. It names the store, as it names a
   sender that is absent.

You may change: `lib/src/graph/engine/` (the controller, `topology.rs`), `lib/src/graph/runtime.rs`,
`lib/src/management/runtime/`, `lib/src/lib_core/api.rs` and `api/`, `lib/src/management.rs`, tests under `lib/tests/management/`, the three files `run.rs`,
`checks.rs` and `findings.rs` of the random runs, a line of `lib/AGENTS.md` that your change makes untrue, and
`deleted-tests.tsv`. Nothing else, and never a model or a rules page. No new setting and no new public name.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings` | no warning |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast` | all pass |
| `new-tests` | each new or changed test 20 times (`--stress-count 20`) | all pass |
| `random-stress` | `stress.py`: the seed 414 on `g7_s3_c2_random_runs_of_building_comfort`, 20 runs; the seed 252 on `g7_s3_c2_random_runs_of_high_risk_containers` and on `c5_random_runs_with_a_window`, 60 runs each | 0 failed |
| `random-wide` | `stress.py` with 4 runs, 4 at once, 50 scripts, from the seeds 1000, 1050, 1100, 1150, 1200 and 1250, for each of the seven graphs | 0 failed |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |

`stress.py` is in `lib/spec/overhaul/`; its first lines say how it is called.

Stop and report when you meet a choice that the rules do not settle or a test that you would have to weaken. Stop after
120 minutes of wall time and report where you are. The report: what changed, each command with the runner's summary line,
each new test with what it said before, your decisions, what no test sees, and what you found and did not repair.
