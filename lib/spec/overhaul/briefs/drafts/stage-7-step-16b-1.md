# Stage 7, step 16b, part 1: a call that has no room is made later, and a removal leaves the store

STEP 7-16b-1: what the engine could not tell the runner while the store was too far behind is told when the store has
gone on, no wait is taken for a refusal, and a removed component leaves `disk`.

DRAFT of 2026-12-31. The code was read while another engineer changed `lib/src/graph/engine/controller/` and
`lib/src/management/`. Look for each name again before you start. "Read" means read in the code, and nothing was run.

## Step 16b: six parts, one after the other

The example of all parts: a logged graph `orders` -> `big-orders` -> `email` with the store `disk`. A host is refused
`kind: logged` until the end of 16c, so what only a logged graph has is tested in the engine (`tests/logged.rs`).
Short: `ctl/` is `lib/src/graph/engine/controller/`, `gr/` is `graph-runner/src/`.

| Part | What | Hours | Files beside `ctl/data_flow.rs`, `ctl/data_flow/logged.rs`, `ctl/tests/logged.rs` |
|---|---|---|---|
| 1, this file | Every follow can wait; a removal | 3 | `ctl/{dependencies,deploy,event_loop,switch}.rs`, `ctl/reconcile/{realize,kept}.rs`, `engine/registry.rs` |
| 2 | The switch is kept, in both kinds of graph | 3 | `lib/src/management/`, `lib_core/api.rs`, `component_stores.rs`, `gr/world.rs` |
| 3 | A loss of data is on disk | 3 to 4 | `ctl/{event_loop,launch}.rs`, `ctl/reconcile/{waits,preview}.rs`, `engine/update_plan.rs`, `lib_core/api.rs`, `management/runtime/{update_planning,driver}.rs`, `gr/{runner,line,object,world}.rs`, `gr/world/on_the_line.rs` |
| 3b | The same for an all-or-nothing change, and for an ID that comes back | 2 | `ctl/open_change.rs`, `management/runtime/{open_change,update_planning,driver}.rs`, `management/runtime/open_change/steps.rs` |
| 4 | What a start keeps; the pruning | 2 to 3 | `gr/world/from_store.rs`, `gr/error.rs`, `management/pruning.rs` |
| 5 | Other ports and inputs; a plan that comes | 3 to 4 | `ctl/reconcile/{preview,execute,waits,realize}.rs`, `component_stores.rs`, `gr/runner.rs`, `gr/world.rs` |

The reason for the order: part 1 makes the one way to come back when there is room, and all others use it. Part 2 needs
only part 1. Part 3 says when the store has an erase, and which loss a host has accepted. Part 3b uses that; it is a part
of its own because it waits for more of the steps before. Part 4 needs part 3 to tell a loss by a host from another
program. Part 5 erases and adds again, so it needs parts 1 and 3. The tasks on erases and pruning are steps of their own
(3, 3b and 4): with part 1 they would be more than eight hours. All six change the three files in the head of the table,
so no two of them, and no other step on `Places::follow`, can run side by side.

**What it needs from the steps before.** The third engine repair, part 2 (findings 16 and 21): it makes the flow
remember an input while its sender is away, in `Places::follow`, `returns`, `has_input` and `comes_back`. Part 1
repairs the waits in the same functions, so it comes after. `plan-8-2-name-waits.md`, task 6: a component that is back
under its ID is built after the old one has left; task 4 here and part 3b need that. `plan-8-2-answers.md`: names of
`ctl/` only. `plan-8-2-late-settings.md` and `plan-8-2-repairs-engine-4b.md`: they change `is_applied` and the put-back,
which part 3b changes too. The engine step that runs now: its changes in `CompletedUpdates` and `own_retries_due` come
before part 3. The management repairs, step C: parts 3 and 4 (`plan_updates`, the first build, `pruning.rs`).

## Where each point of `plan.md` is

- No wait is taken for a refusal: 1. A removal: 1. A removed place holder keeps its rows: 1. Its rename: 1 (a test).
- A stop or a dispose that waits long for the store: 1. The switch, and `set_flow` of a component without a plan: 2.
- The nine calls that do not wait: `leaves`, `disconnect`, `remove`, `sender_is_back` and the `command` of a follow: 1;
  the `command` of a host: 2; `prepares` and `built_with` are not reached any more: 5; `renamed` and `names_provider`
  never answer "wait" (read: they do not call `World::takes_a_call`).
- The mark that a change lost the data; an erase that a crash cut; a change while the store is away: 3, and 3b for an
  all-or-nothing change and for a removed component that is back under its ID.
- A component without an object is asked too: the management repairs, step C. Its draft does not list it: see part 3.
- A lost OUT port that nobody reads; a start that only the logged runner refuses; a reader that has loaded beside a
  provider without a plan (K2); the owner record of the pruning and the scripted store: 4.
- A plan that comes in the same process; other ports or inputs; a reader that keeps the old cause of its sender's port;
  a removed place holder that is back under its ID: 5.
- Closed: a restart returns before the store has the write (`choices.md`, "The three answers", answer 2; the test
  `t2_a_component_of_a_fresh_logged_graph_is_built_started_and_stopped` shows it); a log that opens too late or panics,
  and a new process over RocksDB (16a, part 1); the large error of `with_room` (`Running::has_room` is used).
- 16c: the removal of the store entry of the log (pick 9), a kept memory configuration with `with_graph` (pick 10).

## Your place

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
`python3 lib/spec/overhaul/timed.py --label <label> -- <command>`. One cargo command at a time. `repeat.py` and
`stress.py` are in `lib/spec/overhaul/`; the first lines of each say how they are called.

## Read first

- `lib/spec/AGENTS.md`, all of it, and `lib/spec/overhaul/plan.md`, sections 2, 3.4 and 3.7.
- The rules L1, L2, LG1, LG3, LG5, G5, P5, P8, P12 and P14 in `lib/spec/rules/computation-graph.md`.
- `follow`, `behind`, `inStep`, `released` and `atRest` in `lib/spec/graph_flow_logged.qnt`.
- `gr/world/on_the_line.rs`, its head; `Places::follow`, `Running::calls` and `Running::has_room` in `ctl/data_flow.rs`;
  `next_of_the_log`, `log_goes_on` and `waits_for_room` in `ctl/data_flow/logged.rs`.

## Tasks

1. **A call that has no room is made when there is room** (LG1, L2). `disk` may be no step behind, and a change removes
   `email`. Its `dispose` puts the erase on the line (`Wired::disposed`, `Runner::leaves`). The change is committed a
   moment later, and the line is still full.
   - Today (read): `Places::follow` calls `Runner::leaves`, `disconnect` and `remove` once, and each answers
     `WaitsForTheStore`. After `leaves` that is one line in the log: `has_left` is set, so nobody asks again. The two
     others are asked again at the next change of a host. With `stepsBehind: 0` this is the usual case. The switch in
     `has_again` (`Runner::command`) is lost in the same way.
   - The model: `follow` waits while the line is full, and `behind` names the component until that is done.
   - After it: each component for which such a call waits is in `Places::without_room`, as for `add` and `connect`
     today, and the loop of the controller follows again when there is room. A second follow does only what is left. The
     controller never waits for the store in its own loop.
2. **No wait is taken for a refusal** (L2, D1, P7). Three places, read:
   - `connects_or_says_why` keeps the text of `WaitsForTheStore` in `unconnected`. `DataFlow::connected` then says
     `ConnectionRefused`, and `record_refused_connection` (`ctl/deploy.rs`) gives the reader a failure. The flow makes the
     connection when there is room, but the failure stays until the next reconcile (`clear_resolved_connections`). Example:
     `email` is built and Blocked, because `big-orders` is not there; `big-orders` is added while `disk` is behind.
   - A component that goes and is wanted again: the error of `Running::forgets` becomes `Member::problem`, and its next
     build fails with it.
   - `orders` was removed and is there again, and `big-orders` has run. The wait of `Runner::sender_is_back` is logged as an
     error ("does not go on"), and the new connection gets the failure of the first example. When room comes between the two
     calls, `connect` is refused because the port has its old sender, and nobody asks again.

   After it: such a connection is only not made yet. Its reader has no failure and is not started (`binding_waits`).
   When it is made, the controller binds it by itself, as `follows_the_exchange` (`ctl/switch.rs`) does for one that waited
   for a switch.
3. **A removal leaves nothing** (LG3, P10). After the removal of `email` and the next write of the graph, `disk` has
   nothing of `email` but its epoch (C9), and the runner does not know it. The last row goes with that next write: the
   flow core has it so (`remove_component` in `graph-flow/src/graph_flow.rs`). One case is different and right: a
   removed place holder that `email` still reads. The model takes only the places of the component that left
   (`released`), and its buffer stays for its readers (G5). Today its rows stay until a later start. After it they go
   when `email` goes, in the same process.
4. **A component that is back under its ID** (LG3). `email` is Pending, because its secret store is away. It is removed
   while the runner has no room, and `apply_snapshot` brings it back with the same ID. Today (read): `has_again` takes
   `has_left` back, the erase is never made, and the new object goes on with the data of the removed component. After
   it: `email` waits with no failure until the erase is on the line, and then begins with a new epoch. The same over a
   crash is part 3b.
5. **A stop, a dispose and a shutdown at a store that is behind** (L2, P8, P14). By reading they wait already
   (`Link::ask`, `Wired::rests` and `Wired::disposed` use `Running::calls`), and no test shows it. Such a hook goes on
   when there is room. Else it ends by the limit of the instance, as any `stop` that takes too long, and the graph
   tries it again. A shutdown ends each wait. Repair only what a test shows to be different.
6. **The graph is Changing while a call waits for room** (P12). Today (read): `flow_behind` (`engine/registry.rs`) has the
   Running components that the runner was not told of, and those whose `stop` after a failure is due. So `settled()` can
   return before the runner has followed a removal. In the model the graph is at rest only when the flow has followed
   (`atRest` asks for `inStep`). After it: `without_room` counts too.
7. **The words**: the comments of `without_room`, `has_left` and `Places::follow`, and the head of `logged.rs`.

You may change: the files of part 1 in the table above, one line of another file of `ctl/` that your work forces (name
it), `lib/AGENTS.md` where a sentence becomes untrue, and `lib/spec/overhaul/deleted-tests.tsv`. Never `graph-runner/`,
`graph-flow/`, a model or a rules page. No new setting and no new public name.

## Tests

In `ctl/tests/logged.rs`, with `Shop`. `Script::hold_stored` gives a gate that holds the answer of the store. Each fails
before your change, or the report says why it passes.

- `lg1_a_change_waits_for_the_store`: at a closed gate a change removes `email` and adds `audit`. Nothing fails. After
  the gate opens, with no other change, `audit` runs and the runner does not know `email`. With 0 and 2 steps behind.
- `lg1_a_connection_that_waits_for_room_fails_nobody`: the first example of task 2; look at every publication.
- `p5_a_sender_that_is_back_waits_for_the_store`: the third example; `big-orders` keeps its object and begins again.
- `lg3_a_removal_leaves_nothing_on_disk`, and `lg3_a_removed_place_holder_leaves_with_its_reader`.
- `lg3_a_component_back_under_its_id_begins_again`: with `with_external_ids`, as
  `lg3_what_the_definition_lacks_is_erased_at_the_start` does; one that had an object, and one that had none.
- `lg2_a_place_holder_keeps_its_data_when_its_provider_goes` loses its second change ("A later change asks again ..").
- `lg2_a_place_holder_gets_another_name`: its data stays, and the next process goes on under the new name.
- `l2_a_stop_goes_on_when_the_store_does`, `l2_a_stop_that_waits_too_long_ends_by_its_limit`,
  `l2_a_shutdown_ends_a_call_that_waits`.
- `p12_the_graph_is_changing_while_a_call_waits_for_room`.
- `l2_a_removal_beside_a_source_that_never_pauses`: `orders` pushes in a loop, and the removal of `email` comes to its end.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings` | no warning |
| `lib-tests` | `cargo nextest run --locked -p drasi-lib --no-fail-fast` | all pass |
| `test-graph` | `cargo nextest run --locked -p drasi-test-graph --no-fail-fast` | all pass |
| `new-tests` | `cargo nextest run --locked -p drasi-lib -E 'test(/logged/)' --stress-count 20` | all pass |
| `repeat` | `LIMIT=60 repeat.py`: each new test, 400 runs with 24 at once | 0 failed, none hung |
| `random-wide` | `stress.py` with 4 runs, 4 at once, 50 scripts, from the seeds 1000, 1050, 1100, 1150, 1200 and 1250, for each of the seven graphs | 0 failed, or only what failed before your change |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |

Stop and report when you meet a choice that the rules do not settle, a test that you would have to weaken, a need to
change the runner, or a warning of `timed.py`. Stop after 180 minutes of wall time and report where you are.

## The report

```text
STEP 7-16b-1: done | not done | blocked
Each call of Places::follow: what it does when there is no room, and who makes it again
Changed: <files, lines added and removed>
Oracle: <each command, and the runner's summary line>
Tests: <new and changed, each with what it shows, and that it failed before>
Not done / Not confirmed: <…>
For the primary: <choices, each with the example and what you would pick>
Found and not fixed: <…>
```

## Open points for the primary

1. **Changing or Settled while a removal waits for `disk`** (task 6). A: Changing, so `settled()` waits until the
   runner has followed. B: Settled, because the graph waits for something outside it (T2). I recommend A: the wait ends
   by itself, and the step is the graph's own. The price: with a store that hangs, the graph is Changing until it answers.
2. **A cause for a moment.** A component that is not built yet for want of room is Pending, and `needs_fixing` names the
   store for that time (`waits_for_room`, today). A: leave it, and let 16c choose the words (pick 6). B: no cause, as
   nothing needs fixing. I recommend A.
3. **No order at a full line.** When several sources push without a pause, a call of the controller gets its room by
   chance (`plan.md`, stage 7, item 11, open 2). The last test looks at one source. An order needs a change of the runner.
   I recommend to leave it until that test fails.
