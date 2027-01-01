# Stage 7, step 16b, part 3: a loss of data is on disk

STEP 7-16b-3: when a best-effort change loses the data of a component, that data does not come back, also when the
process ends at any moment after the change was accepted.

**Replaced on 2027-01-01 by `../stage-7-step-16b-3.md`.** Step 6-C1 has brought a record of whose data a store has, and with
it one comparison does what this page does with marks and open updates.

DRAFT of 2026-12-31. The order of the parts and the map of the plan's points are in `drafts/stage-7-step-16b-1.md`. This
part comes after part 1 and not beside part 2. It comes after the engine steps of plan 8.2 that run now: `CompletedUpdates`
(`ctl/event_loop.rs`) and `own_retries_due` (`driver.rs`) had changes in them that were not committed. And it comes after
the management repairs, step C. An all-or-nothing change is part 3b. The code was read while another engineer changed it:
look for each name again. "Read" means read in the code, and nothing was run. Short: `ctl/` is
`lib/src/graph/engine/controller/`, `gr/` is `graph-runner/src/`.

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
- The rules G6, P10, L4, LG2 to LG5 in `lib/spec/rules/computation-graph.md`; the unit rules 5, 50 and 61.
- `follow`, `keeps`, `begunAgain`, `released` and `crash` in `lib/spec/graph_flow_logged.qnt`. `born` is the epoch with
  which a component began. A crash leaves it, and a component whose new beginning `disk` lacks begins again.
- `choices.md`: "A logged graph with data", picks 8 and 11; "A component without an object is asked too"; and "What the
  model keeps across a crash about a component that began again".
- In `graph-flow/src/graph_flow.rs` the doc of `GraphFlow::logged`, "The caller repeats each erase that was open".
- `CompletedUpdates` in `ctl/event_loop.rs`; `complete_ready_updates` and `plan_updates` in
  `lib/src/management/runtime/update_planning.rs`; `own_retries_due` in `driver.rs` there; `goes_on_with` in
  `lib/src/lib_core/api.rs`.

## The case

`big-orders` has counted 100 orders. The host changes a setting, and the kind of `big-orders` says that the change loses
its data (`Loss::Data`). The change is in the journal with that word. So the count begins at 0, whatever happens next.

**Today** (read):
- For a component without an object only a mark in memory says it (`Mailbox::begins_again`, set by `Link::loses_its_data`
  and `Link::closes_the_store`). The erase happens when the next object is built (`Wired::built`). A crash before that
  brings the 100 back.
- While `disk` is away there is no runner, so there is not even that mark.
- The journal keeps an update until it is complete. `CompletedUpdates` calls an update complete at once when the component
  is not built, and else when its new object has it. Neither asks if the store of the log has the erase.
- A later change of the same component closes the update too (`replaced_at_the_end` in `lib/src/management/journal.rs`).
- A new process reads the updates that are not complete, and `commit_desired` (`ctl/reconcile/commit.rs`) gives each to
  its component as `Instance::pending_update`. But `makes_the_logged_runner` gives the runner no open erase.

**The rule.** The loss is a removal and an addition: the data goes through the line, and the component begins again with a
new epoch (LG3, pick 11). An erase is open until the store has *the new beginning that follows it*. The erase alone is not
enough: a source, and a reader that never had its starting data, look after it as if they had stayed.

## Tasks

1. **The runner says when the store has a loss** (pick 8). *What the runner lacks: about 60 lines*, in `gr/runner.rs`,
   `gr/line.rs`, `gr/object.rs`, `gr/world.rs` and `gr/world/on_the_line.rs`. No change of the flow core.
   - `Runner::leaves`, and `Runner::built` when the component begins again, answer with a place on the line. The place of
     `leaves` is its erase. The place of `built` is the new beginning. After an open erase of the first graph the first
     object begins again too, although the engine says that it goes on: then `built` has a place as well.
   - The line can have room for the erase and none for the beginning. By reading, the beginning is then the next write,
     because every other call, push and step waits while a `Rest` is there (`World::has_room`). If that is not so, the
     runner says for each component whether the store has its last beginning.
   - `LineNow` says through which place the store has the line, and one call waits for a place. In a memory graph every
     place is there at once.
2. **Ports that nobody can read are not other ports** (G6, unit rule 61). *Before task 4: without it a wrong word of the
   planner would erase.* The type of `big-orders` refuses the stored `size: 0`, and a new definition says `size: 1`. The
   setting has the mark `keeps_data`. Today (read): `other_ports` (`lib/src/graph/engine/update_plan.rs`) compares the
   ports for the old settings, which nobody can read, with the new ones, and calls them other. So `plan_by_loss` says
   `Loss::Data`. After it: the old ports of a place holder are those that the graph has (`FlowView::ports_of`, by name).
   When there is no runner either, the word of the type counts. `plan_updates` and the preview of the engine give one
   answer. The test `lg2_a_place_holder_stays_one_until_the_next_process` needs this to stay as it is.
3. **A component without an object is asked too** (`choices.md`; G6). *Only if step C of the management repairs did not do
   it: see open point 3.* `big-orders` waits for its secret store `vault`, or `disk` is not open yet, and a change has
   `setting: 2`. Today (read): `plan_updates` passes over a component that is not built (`is_not_built`). So there is no
   update, and nobody knows of the loss. After it: in a logged graph the type is asked whenever the component is not new.
   One whose plugin is missing is not asked: a change of its own entry is refused already (T1), and a change of another
   part must not fail because of it.
4. **The erase goes on the line as soon as the component has no object** (LG3). Three places leave only the mark today:
   - `Wired::disposed` with `Leaves::Nothing`, for an object that the runner has: it calls `object_gone`;
   - the same for an object that the runner never got: it returns at once, and `Link::gives_up_the_data`, which comes
     after it (`ctl/launch.rs`), does nothing in a logged graph;
   - `Link::loses_its_data`, called from the loop of the controller (`stop_instance`, `ctl/reconcile/waits.rs`). That must
     not wait for the store: without room the erase is made later, in the way of part 1, and the next object waits for it.

   Each calls `Runner::leaves` in a logged graph. Then the runner has no data of the component (`World::has_data`), and its
   next object begins again, whatever the engine says. The component stays in the graph for a host. One that has its object
   keeps its data until the exchange: the new object can fail to be built, and the old one goes on (unit rule 50).
5. **A new process repeats each open erase before anything else of the component** (LG3). `open_erases` of `WholeGraph`
   gets each component whose `pending_update` loses its data, also one without a plan. The runner does the rest (read:
   `follows_at_first`; the test `lg3_an_open_erase_is_repeated`). The same place serves a change that was accepted while
   `disk` was away: the log opens later, and the runner gets the erase with its first graph.
6. **An update that loses data is complete when the store has the new beginning.** `CompletedUpdates` asks that in a logged
   graph. The driver looks again at each publication of the graph, so the answer of the store must make one
   (`MetadataChanges::notify`). A component that is not built, because its secret store is away, for example, keeps its
   update open, and that must not hold the graph: it is Settled with a cause, as today (P12). `goes_on_with` would say
   "goes on" there. `own_retries_due` (`driver.rs`) asks it too: an update that waits only for the store needs no pass.
7. **A later change does not hide an open loss** (U3 of `drasilib_unit.qnt`, G6). *Goes with task 6, which is not complete
   without it.* `big-orders` waits for `vault`, or `disk` is behind. A change with `setting: 2` loses its data, and a second
   change has `keptSetting: 1`. Today (read): the second change closes the update of the first. `plan_updates` has the right
   rule ("the later plan loses it too"), but only while the graph has not applied the first change (`unfinished`). So the
   journal can forget the loss. After it: in a logged graph an update that loses data counts as unfinished until it is
   complete.
8. **The words**: `Mailbox::begins_again`, `Wired::built`, the head of `ctl/data_flow/logged.rs`, and `gr/lib.rs` ("An erase
   is done when ..").

**Not in this part**: an all-or-nothing change, and an ID that comes back (part 3b); a component whose plugin has other
ports (part 4); other ports and inputs (part 5); the store of a component on disk in a memory graph (step C, point 9c).

You may change: the files named in the tasks, `ctl/reconcile/preview.rs`, `ctl/data_flow.rs`, `ctl/data_flow/logged.rs`,
`ctl/launch.rs`, `lib/src/management/runtime/driver.rs`, the tests named here, `graph-runner/tests/runner/`,
`lib/AGENTS.md`, and `lib/spec/overhaul/deleted-tests.tsv`. Never `graph-flow/`, a model or a rules page. No new public
name of `drasi-lib`.

## Tests

In `ctl/tests/logged.rs`, with `Shop::that_counts`; `setting` loses the data and `keptSetting` does not.
- `lg3_an_erase_that_a_crash_cut_is_done_first`: the change with `setting: 2`, and a crash at each write that it makes and
  after each (`crash_at_write`, `crash_after_write`), with 0 and 2 steps behind. The next process counts from 1, with a new
  epoch, and `email` gets each later order once.
- `lg3_a_loss_before_the_next_build_is_on_disk`: the new object cannot be built (`fail_next(Hook::Initialize)`); then a
  crash. With `keptSetting` the count goes on.
- `lg3_a_loss_while_the_store_is_away_is_on_disk`: `OpensBadly`; the change is accepted; the log opens. Once in the same
  process, and once in the next one.
- `g6_a_loss_is_complete_when_the_store_has_it`: at a closed gate the configuration store has the update still, and
  `settled()` waits. After the gate opens it has none.
- `p12_a_loss_that_waits_for_a_part_lets_the_graph_settle`: `vault` is away. `settled()` answers, and the update is open.
  When `vault` is there, `big-orders` begins again.
- `u3_a_later_change_does_not_hide_an_open_loss`: both examples of task 7, each with a crash after the second change: the
  count begins at 1.
- `u50_a_new_object_that_is_not_built_loses_nothing`: the old object goes on with its count; nothing is erased.
- `g6_a_component_without_an_object_is_asked_what_it_loses`: `vault` is away; with `setting` and with `keptSetting`.
- `g6_ports_that_nobody_can_read_are_not_other_ports`: with `Picky`. The preview says that `big-orders` loses no data, and
  after the change and a restart its count goes on.

In `graph-runner/tests/runner/line.rs`: `lg3_a_loss_has_its_place_on_the_line`, with 0, 1 and 3 steps behind, and in a
memory graph.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-flow` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph -p drasi-graph-runner --all-targets -- -D warnings` | no warning |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast` | all pass |
| `runner-tests` | `cargo nextest run --locked -p drasi-graph-runner --no-fail-fast` | all pass |
| `new-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph -E 'test(/logged/)' --stress-count 20` | all pass |
| `repeat` | `LIMIT=60 repeat.py`: each new test, 400 runs with 24 at once | 0 failed, none hung |
| `random-wide` | `stress.py` with 4 runs, 4 at once, 50 scripts, from the seeds 1000, 1050, 1100, 1150, 1200 and 1250, for each of the seven graphs | 0 failed, or only what failed before your change |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |

Stop and report when you meet a choice that the rules do not settle, a test that you would have to weaken, a need to
change the flow core, or a warning of `timed.py`. Stop after 180 minutes of wall time and report where you are.

## The report

```text
STEP 7-16b-3: done | not done | blocked
A loss from the acceptance to the disk: <each step, what a crash after it leaves, and what the next process does>
What the runner says now: <the calls and the types, as a caller writes them>
Changed: <files, lines added and removed>
Oracle: <each command, and the runner's summary line>
Tests: <new and changed, each with what it shows, and that it failed before>
Not done / Not confirmed: <…>
For the primary: <choices, each with the example and what you would pick>
Found and not fixed: <…>
```

## Open points for the primary

1. **The time between the two stores.** `disk` has the new beginning of `big-orders`, and the journal does not say yet that
   the update is complete. A crash there erases a second time: a `big-orders` that starts empty has lost the orders that it
   counted since, although `orders` was told that they are accepted. In a long change this can be many seconds. In the model it
   does not happen: `born` tells that `disk` has the beginning, and the component goes on. A: accept it, and complete the
   update as soon as the store answers. B: the write of the new beginning has the ID of the update too, so the next process
   sees that this erase is done. B is about 80 lines in the runner and the stored form, and no change of a model. It goes
   against an earlier pick of yours (stage 7, step 4: the store gets no mark for "erased"). I recommend A in this part, and
   B as a small step of its own before the end of 16c, when hosts can have a logged graph. When the erase gets a mark too, B
   also closes the open point of part 3b.
2. **When is a loss complete?** A: when the store has the new beginning (this text). B: when it has the erase: these are the
   words of your pick of stage 7, step 4. I recommend A. The doc of `GraphFlow::logged` says why B is too early: after a
   crash a source looks as if it had stayed. It goes on with its old epoch, and its readers do not restart.
3. **Who does task 3?** A: the step C of the management repairs. Its draft (`drafts/stage-6-management-repairs.md`) does not
   list it, so its brief needs the point, with a test in a memory graph. B: this part, for a logged graph only. I recommend
   A: the choice in `choices.md` is about both kinds of graph.
