# Stage 7, step 16b, part 3b: a loss in an all-or-nothing change, and an ID that comes back

STEP 7-16b-3b: what an all-or-nothing change loses is on disk before the change ends, and a removed component that is
back under its ID begins again once, also when the process ends at any moment.

**Replaced on 2027-01-01 by `../stage-7-step-16b-3.md`.** Step 6-C1 has brought a record of whose data a store has, and with
it one comparison does what this page does with marks and open updates.

DRAFT of 2026-12-31. The order of the parts and the map of the plan's points are in `drafts/stage-7-step-16b-1.md`. This
part comes after part 3: it uses the places on the line, the open erases and the rule "a loss is complete when the store has
the new beginning" from there. It comes after `plan-8-2-late-settings.md` and `plan-8-2-repairs-engine-4b.md` (they change
`is_applied` and the put-back), and after the management repairs, step C. The code was read while another engineer changed
it: look for each name again. "Read" means read in the code, and nothing was run. Short: `ctl/` is
`lib/src/graph/engine/controller/`, `rt/` is `lib/src/management/runtime/`.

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
- The report of part 3, and "The rule" in its brief.
- The rules G6, P10, LG3 and LG5 in `lib/spec/rules/computation-graph.md`; the unit rules 20, 33, 34, 55 to 59 and 61.
- `choices.md`: "The three answers that stage 7, step 16 needs", answer 1.
- `is_applied` in `ctl/open_change.rs`; `begins_the_apply` and `ends_the_change` in `rt/open_change/steps.rs`;
  `write_put_back` and `complete_put_back` in `rt/open_change.rs`; `finish_directives` and `unbuilt_erasures` in
  `rt/update_planning.rs`.

## Tasks

1. **An all-or-nothing change is applied when the store has each loss of it** (unit rules 34 and 61).
   - Example: `big-orders` has counted 100 orders. An all-or-nothing change with `setting: 2` loses that.
   - Today (read): the store has the updates of the change as complete before the graph applies it: the mark says that the
     apply has begun (`begins_the_apply`). So part 3 does not help here: when the change has ended, nothing on disk says
     that the loss is open. A crash before `disk` has the new beginning brings the 100 back.
   - After it: `is_applied` also asks that `disk` has the new beginning of each component whose data the change loses. Until
     then the change is open, and a crash puts it back. The removals come after that point (unit rule 34), so nothing is
     removed for good before the losses are on disk. For a component that waits for a part, see the open point.
   - A put-back is an entry with updates of its own, and `complete_put_back` leaves those open that lose the data. So the
     tasks of part 3 cover it: after a loss it does not bring the data back (answer 1).
2. **A component that is back under its ID, over a crash** (LG3, LG5).
   - Example: `email` is removed, and `apply_snapshot` brings it back with the same ID. Then the process ends before `disk`
     has the erase. The next process has `email` in its definition, and old data in the log.
   - Today (read): `finish_directives` marks the erasure complete when the graph has removed the component, and leaves it
     open while a component with that ID is in the graph.
   - After it: in a logged graph the erasure is complete when the store has the erase and, if the component is there again,
     its new beginning. A component of the definition whose erasure is open is in `open_erases`.
   - *Both halves are needed.* With the second one alone each new process would erase the component again, because the
     erasure stays open as long as the component is there.
   - A removal without a return needs nothing: a new process brings the component back for one pass and removes it
     (`unbuilt_erasures`), or the first write erases what the definition lacks. Show that with a test.
   - See first what `plan-8-2-name-waits.md`, task 6, left there.
3. **The words**: the docs of `is_applied`, `begins_the_apply` and `finish_directives`, and the sentences of
   `lib/AGENTS.md` on an all-or-nothing change that is open.

**Not in this part**: the loss of a best-effort change (part 3); other ports (parts 4 and 5); a crash of the
configuration store.

You may change: `ctl/open_change.rs`, `ctl/data_flow.rs`, `ctl/data_flow/logged.rs`, `ctl/tests/logged.rs`,
`rt/update_planning.rs`, `rt/open_change.rs`, `rt/open_change/steps.rs`, `rt/driver.rs`, `lib/AGENTS.md`, and
`lib/spec/overhaul/deleted-tests.tsv`. Never `graph-runner/`, `graph-flow/`, a model or a rules page. No new public name.

## Tests

In `ctl/tests/logged.rs`, with `Shop::that_counts`; `setting` loses the data and `keptSetting` does not. With 0 and 2 steps
behind.
- `u34_a_change_ends_when_the_store_has_its_losses`: while the gate (`hold_stored`) holds the write of the new beginning,
  the change is open. After the gate opens it ends.
- `u61_a_crash_in_a_change_never_brings_lost_data_back`: a crash at each write of the change and after each
  (`crash_at_write`, `crash_after_write`). The next process has the settings from before, or those of the change. Its count
  goes on only if the apply had not begun, and else it begins at 1.
- `u61_a_put_back_after_a_loss_begins_again`: the change is put back after the switch of `big-orders`; also with a crash at
  each write of the put-back.
- `lg3_a_component_back_under_its_id_begins_again_after_a_crash`: a crash at each write. A third process goes on with the
  new data and erases nothing.
- `lg3_a_removal_that_a_crash_cut_is_done_by_the_next_process`: `email` does not come back, and `disk` has nothing of it.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings` | no warning |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast` | all pass |
| `new-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph -E 'test(/logged/)' --stress-count 20` | all pass |
| `repeat` | `LIMIT=60 repeat.py`: each new test, 400 runs with 24 at once | 0 failed, none hung |
| `random-wide` | `stress.py` with 4 runs, 4 at once, 50 scripts, from the seeds 1000, 1050, 1100, 1150, 1200 and 1250, for each of the seven graphs | 0 failed, or only what failed before your change |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |

Stop and report when you meet a choice that the rules do not settle, a test that you would have to weaken, a need to
change the runner, or a warning of `timed.py`. Stop after 120 minutes of wall time and report where you are. If the time is
short, task 2 can be left whole, with its tests: say so.

## The report

```text
STEP 7-16b-3b: done | not done | blocked
An all-or-nothing change that loses data: <each step, what a crash after it leaves, and what the next process does>
Changed: <files, lines added and removed>
Oracle: <each command, and the runner's summary line>
Tests: <new and changed, each with what it shows, and that it failed before>
Not done / Not confirmed: <…>
For the primary: <choices, each with the example and what you would pick>
Found and not fixed: <…>
```

## Open point for the primary

**A component that waits for a part, in an all-or-nothing change that loses its data.** `big-orders` has no object, because
`vault` is away. By reading, the change is applied while it waits: `is_applied` asks for an object only of what the change
adds. And the store has its update as complete from the begin of the apply. So after the end nothing says that it still has
to begin again.
- A: for such a component the erase on disk is enough for "applied". What stays wrong: after a crash a source, or a reader
  that never had its starting data, looks as if it had stayed, and its readers do not restart.
- B: the log keeps a mark "erased, not begun again".
- C: the change stays open until `vault` is there.

I recommend A in this part, and B together with choice B of the first open point of part 3: one mark in the log closes both.
C would hold a whole change for a part that can be away for days.
