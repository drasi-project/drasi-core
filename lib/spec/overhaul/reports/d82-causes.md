# Plan 8.2, second half: the causes of the 20 faults (engineer d82, tree `vx`, 2026-12-31)

`S/` is `<work>/.overhaul/scratch/d82/`. `ctl/` is
`lib/src/graph/engine/controller/`, `rt/` is `lib/src/management/runtime/`. Example: `orders` -> `big-orders` -> `email`.
Rules: P, T, W, G, B are in `lib/spec/rules/computation-graph.md`, UF5 too. Actions without a model name are in
`component_state.qnt`.

## Result

- 18 of the 20 tests are right, and each has a trial repair. Fault 19 is a question (below).
  "Test is right" means that a rule or a model decides it as the test says; the line of the fault names it.
- The four that pass: 3 passed 50 of 50 and more. Fault 18 is a fault of timing and still there under load.
- The three sightings are explained: one is a fault of the test program, two are faults of DrasiLib with a repair.
- 15 patches, `S/patches/A` to `O`. Applied in the order of the letters they give the tree that the runs below are of.
  Each applies alone but L (`patch --dry-run`; not built alone). B, G and L use the set that A adds, so they
  need A to compile.

| Run (`timed.py` label), on the tree with A to O | Summary line |
|---|---|
| `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast` (d82-full) | 1242 tests run: 1242 passed, 29 skipped |
| `cargo nextest run --locked -p drasi-graph-runner --no-fail-fast` (d82-runner) | 499 tests run: 499 passed, 0 skipped |
| 19 of the 20 findings (all but 19), `--run-ignored ignored-only --stress-count 20` (d82-all20) | 20/20 stress run iterations: 20 passed |

The repairs break no test of these crates. Not run: clippy, other crates, `conformance.py`, a long random campaign with
the left-out cases of `findings.rs` back in. `cargo fmt --check` names three places (`graph-runner/src/world.rs`,
`ctl/completion.rs`, `ctl/data_flow.rs`).

## The four that pass

50 runs of each on the unchanged tree, alone: 200 of 200 passed. Beside the other findings:

| # | 40 runs beside the others, unchanged tree | Note |
|---|---|---|
| 18 | 37 passed, 3 failed | timing; see fault 18 |
| 8, 20, 6 | 40 passed each | see the next lines for 20 |

- Fault 20: 1200 more runs on the unchanged tree: 3 failed, with the error of fault 18 (M). 2700 runs with A to M passed. One other failure is **not explained**: "the graph does not settle", 1 of 60 runs with
  A to M. It did not come again in 2700 and 120 runs. The program had no print then, so I know nothing more.
- What repaired them: `updateDue` (an update in place goes to the object at once, whatever the state) with
  `settle_exchanges` and the new object for a Failed component. This is step 6b (brief `stage-6-step-6b.md`). r82 worked on
  m55; the change is in m60-try and not in m59-try. This is from reading the trees; I did not take the change out to prove it.

## The faults

**1. P9. Test is right.** The loop over `activation` in `Command::ReconcileComponents` (`ctl/event_loop.rs`) queues a start for each
component that ran when the change was planned (`Driver::realize`, `rt/driver.rs`). It does not see a stop that came since.
Model: `requestStop` (`toRun: false`), `canAutoStart`. Repair: **A**. Group 1.

**2. T3, P12. Test is right.** `settle_exchanges` (`ctl/reconcile/waits.rs`) waits only for updated components and switches. For a component
to remove that starts or stops, `execute` refuses with `OperationInProgress`; the driver keeps it in `status.error` and nobody
tries again. Model: `requestRemove` is valid in every state. Repair: **I**. Group 3.

**3. T3. Test is right.** `Runtime::retry_component` (`lib/src/graph/runtime.rs`) sends a stop request when a `stop` failed. The stop succeeds and
the removal is forgotten. Model: `requestCleanupAgain` keeps `retire`. Repair: **H**. Group 2. An open part is below.

**4. P13. Test is right.** The same line as 3: the stop request clears `Operations::failed_before_stop`, so the first failure is lost.
Model: `requestCleanupAgain` keeps the failure, and `stopReturnsOf` then gives Failed. Repair: **H**. Group 2.

**5. P13, G9. Test is right.** `stop_instance` (`ctl/reconcile/waits.rs`) acknowledges the failure of each Failed component that a change
touches, also when only its sender leaves. Model: `settle` leaves a Failed component Failed. Repair: **D** (only a
retry acknowledges). Group 2.

**6. T1. Test is right.** Passes; see above.

**7. W3, P5. Test is right.** `acknowledge_stop` (`ctl/stop.rs`) and `withdraw_start` (`ctl/completion.rs`) clear `waiting_for` at a stop, so
Blocked becomes Stopped and no cause is named. Model: `requestStopBlocked` keeps Blocked. Repair: **C**. Group 1.

**8. P12. Test is right.** Passes; see above.

**9. P9. Test is right.** `Runtime::stop_component` (`lib/src/graph/runtime.rs`) only acknowledges the failure of a damaged object; the object stays and
nothing replaces it. Model: `requestStopDamaged` (`toRun: false, retire: Replacement`). Repair: **J** (98 lines of patch, 26
changed). Limit: an object that the program supplied cannot be replaced. Group 1.

**10. P12, P8. Test is right.** `stop_instance` publishes Stopped for a Failed component that the graph tries again, and its start is
queued later. Between them nothing is due and `settled` answers. Model: `retryStart` goes from Failed to Starting, and
`graphWillAct`. Repair: **L** (`Operations::retrying`, `ctl/operations.rs` `publish_next_steps`). `Runtime::start_again` has the same
short gap (read, not shown by a test). Group 2.

**11. P5. Test is right.** `waiting_starts` in `execute` (`ctl/reconcile/execute.rs`) keeps the queued start of `plan.replace` only. The second
sender's change has the reader in `plan.restart`: it gets `deferred_activation` again and `eligible` (`ctl/additions.rs`)
refuses its start for ever. Model: `settle`, `canAutoStart`. Repair: **G**. Group 1.

**12. UF5. Test is right.** `complete_exchange` (`ctl/switch.rs`) starts the new object only if the switch has `to_run`. A reader that lost its
place first is Failed, has no `to_run`, and the exchange clears the failure: Stopped, no cause. Model: `switchedNode`
(`unit_change.qnt`) keeps `toRun`. Repair: **B**. Group 1.

**13. G9, P5. Test is right.** `moves_the_input` (`graph-runner/src/world/sender_back.rs`) gives the reader the connection to the new sender but leaves
the old one in `lost_at_the_load`. Each start then asks for a component that is gone ("the graph has no ComponentId").
Model: `requestStart` after an error (G9). Repair: **E**. Group 4.

**14. P9. Test is right.** The same loop as 1: `deferred_activation` is set by a user's stop and by the graph, so the loop cannot tell
them apart. Model: `canAutoStart` needs `toRun`. Repair: **A**. Group 1.

**15. P5. Test is right.** `preview_with_updates` (`ctl/reconcile/preview.rs`) takes each component that is built `beside` out of `restart`, also one whose
sender leaves. Model: `settle` (`lostInput`). Repair: **K**. Group 3.

**16. P5, K2, choice 37. Test is right.** `DataFlow::follow` (`ctl/data_flow.rs`) forgets the input of a stopped reader at the second leave,
because the disconnect succeeds when the reader has no place. The return then looks like a new connection, and
the reader gets a new object. Repair: **F**. Group 4.

**17. P9. Test is right.** The new object of 16 fails once, and the loop of 1 starts it after the second build. Repair: **A** ends
it alone, and F takes its trigger away. Group 1.

**18. G9, P12. Test is right.** `execute` (`ctl/reconcile/execute.rs`) waits for `prepare_owned` after the preview. A component of `plan.update` can lose its
place there, and its `stop` begins. `commit_desired` (`ctl/reconcile/commit.rs`) cannot take its lease, answers
`OperationInProgress`, and the change is given up as in 2. Model: `updateDue`, `needsNew` (`unit_change.qnt`). Repair: **M**. Group 3.

**19. No rule decides it.** See the questions.

**20. P12. Test is right.** Passes; see above. Its rare failure is 18.

## The three sightings

r82's graph "Small" is not in the tree. I built it again from its logs in my scratch copy, and took it out after.

1. **A hook after a rest that no line named (Small 23797): a fault of DrasiLib.** 4 of 20 runs failed on the unchanged tree, 7 of
   20 with A to M. A reader gives up a load (A8) while a call of `step` for it still goes on. The flow then says `Starts`, and
   `World::has_work` (`graph-runner/src/world/idle.rs`) counts no work, so `DrasiLib::idle` answers. The step panics and the graph
   calls `stop` after the rest. A print in `has_work` showed that state. No rule names `idle`; its own promise (`lib/src/lib_core/api.rs`) is
   that no component has work. Repair: **O**. With it 100 of 100 runs passed. Group 4.
2. **A start of a damaged object (Small 21111): a fault of the test program.** 1 of 20 runs with A to M, 0 of 20 on the unchanged
   tree, 0 of 60 with O. The output (`S/sighting-21111.txt`) shows each `Stop` of that object as `ok`, so none panicked.
   `Run::fail` (`run.rs`) counts the calls and then sets the panic. My reading: a `stop` came between the two, so the panic is for
   the next call and the check blames an earlier one. The script should give the number of the call that it armed.
3. **"did not reach its processing or cleanup boundary" (Small 10988, OTel 2130/41): a fault of DrasiLib, P12.** The seeds pass
   now because `findings.rs` leaves that case out (finding 3). By hand: a change of a setting of `orders`, whose `stop` panics, then
   the removal of `orders`. `holds_starts` (`ctl/switch.rs`) is true for a switch whose `stop` has failed, so `settle_exchanges` waits
   for a step that nobody takes until its limit. I saw the wait pass the 20 s of the test graph, not the error text itself.
   Repair: **N** (one condition). The same case then ended in 3 ms, with `orders` gone. Group 3.

## Questions for `main`

1. **Fault 19.** Smallest case: `run` of `orders` returns an error at once, and `settled` answers while the call still goes on. In
   20 of 20 tries it answered early although the call had begun; with 150 microseconds more it never did. P12 says Changing
   "while the graph has a step of its own to take". A `run` that goes on is no step of the graph, and `fails` can come at any
   time. `call-sites.md`, question 15: "`settled` says that the graph has stopped changing. It says nothing about data." So the
   test asks for more than a rule says. Is the test to wait for the end of `run` itself?
2. **A removal after a `stop` that failed for good.** With N the removal calls the clean-up again by itself. In the model
   `requestRemove` calls no hook then, and only `requestCleanupAgain` does. `lib/AGENTS.md` names a stop request, a retry and a
   shutdown for the new call, not a removal. Which one is right?

## Open after the repairs

- **Fault 3, second part (P12, P8).** While a removal waits for its `stop`, `settled` answers "could not be applied", also when the
  graph calls `stop` again by itself and the removal succeeds later (seen: an error, then gone within 3 s). `rt/driver.rs`
  writes the failed report to `status.error`. Repair, not made: a report whose only failure is a `stop` or a `dispose` is
  no error of the change; with retries left the graph is Changing, and without it is Settled with `CleanUpFailed`.

## Groups, in the order of repair

| Group | Cause | Faults | Patches | Files |
|---|---|---|---|---|
| 1 | The engine does not keep "to run" (`toRun`) as one fact, so a stop, a wait or an exchange loses it | 1, 7, 9, 11, 12, 14, 17 | A, B, C, G, J | `lib/src/graph/engine.rs`, `engine/builder.rs`, `engine/control.rs`, `graph/runtime.rs`; `ctl/`: `event_loop.rs`, `handle_requests.rs`, `completion.rs`, `switch.rs`, `stop.rs`, `reconcile/commit.rs`, `reconcile/execute.rs` |
| 2 | A retry or a change clears a failure as if a person had asked for a stop | 3, 4, 5, 10 | D, H, L | `graph/runtime.rs`; `ctl/`: `event_loop.rs`, `operations.rs`, `reconcile/waits.rs`, `reconcile/execute.rs` |
| 3 | A change meets an operation that goes on or has failed, and gives up, waits for nothing, or passes over it | 2, 15, 18, (20), sighting 3 | I, K, M, N | `ctl/`: `reconcile/waits.rs`, `reconcile/execute.rs`, `reconcile/preview.rs`, `switch.rs` |
| 4 | The data flow keeps old facts about an input or a load | 13, 16, sighting 1 | E, F, O | `graph-runner/src/`: `world.rs`, `work.rs`, `world/idle.rs`, `world/load.rs`, `world/sender_back.rs`; `ctl/data_flow.rs` |

- Group 1 comes first because B, G and L need the set of A. A better form of group 1 is one field `to_run` for each component,
  as in the model, in place of `deferred_activation`, `pending_auto_start`, `Switch::to_run` and the set of A.
- `rt/` is changed by no patch; only the open part of fault 3 needs it. The kit needs no change for a repair of DrasiLib;
  `components/test-graph/tests/random_runs/run.rs` needs one for sighting 2.
- Files of another engineer: every file under `ctl/` is of `s6-6cl`.
- `findings.rs` is unchanged. A repair takes the `ignore` of its test and its part of `without_the_findings` away.
