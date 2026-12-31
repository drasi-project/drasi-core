# Review: the logged graph in the flow core

Reviewer `review-flow`, 2026-12-30. Reviewed tree: `.overhaul/review/flow-logged/drasi-core` (`graph-flow/`).
No source was changed. My scratch tests are `graph-flow/tests/scratch_review.rs`, and the runs, example graphs
and fault scripts are in `review-runs/` of that tree.

**In short.** `Flow` (the data alone) agrees with `lcg.qnt` in every run that I made, also on two harder graphs of my
own. The joined part, `GraphFlow`, differs from the model in two places. Runs of the model prove both, through the
engineer's own replay driver. The recorded runs are honest but shallow: none of them, and none of my fresh runs of the
unchanged logged graphs, meets either place, and seven faults that matter pass all 212 tests.

| How bad | Count |
|---|---|
| Can lose data | 1 (finding 1) |
| Breaks a rule / missing for a rule | 2 (findings 2, 3) |
| Weak test | 3 (findings 4, 5, 6) |
| Note | 5 (findings 7 to 11) |

## Findings, the worst first

### 1. After a crash the flow forgets a removal that it had not followed. Can lose data

- **Where**: `GraphFlow::crash` with `note_behind` and `follow` (`src/graph_flow.rs`).
- **Rule**: LG3 (a component that is added again begins again), LG5 (a crash takes back no part of the definition), LG1.
  In the model the state is `NotInGraph` before the flow follows it, `statesAfterACrash` keeps that, and
  `objectEvent` is then `erased`, so `behind` names the component and nothing but `disk` goes on.
- **What is wrong**: `crash` works from `joint.lifecycle`, which is the last report that was *followed*. When
  `changed(email, NotInGraph)` was refused because the line is full, `joint.lifecycle` still says `AtRest`. After the
  crash `behind()` does not name `email`.
- **Smallest case** (`removal_and_crash`, one step ahead): `email` is stopped and has lost its object, `orders` pushes
  (the line is full), the removal answers `LineIsFull`, then a crash. Printed:
  `email is AtRest, behind [ComponentId(0)], place Placed`. Then `orders pushes: Ok(())`, where the model allows no step.
  Added again, `email` has `epoch 1, born 1, place Placed`: it goes on from its old position, though its own state was
  erased with the removal. The model begins it again with epoch 2.
- **Proof from the model**: `graph_flow_logged_replace` with `MAX_REQUESTS = 4` and a step that favours a crash while an
  erasure is due. 205 of 400 runs have such a crash. Replay: `run 48, step 34, action crash: the model has [0]
  behind, the code []`. In that run the crash comes before the report was made at all.
- **When it happens**: only when the component had already lost its object before it leaves the graph. When both come in
  one report the code is right (21 such crashes replayed and passed).
- **How far it reaches**: a host that reports `NotInGraph` again for each component that its definition does not have
  is safe. The contract of `crash` says that `behind()` names them, so a host has no reason to.

### 2. A reader that is released leaves its records in the sender's buffer. Breaks a rule, in BOTH graphs

- **Where**: `World::released` (`src/world.rs`). It takes the position away and does not trim the buffers.
- **Rule**: C2, A2, A3, LG3, G5; the model's `settled` calls `tidy`, and the check
  `aBufferKeepsWhatAReaderHasNotProcessed` says that a buffer with no placed reader is empty.
- **Smallest case** (`released_keeps_records`): `orders` pushes one record, `email` is stopped with `Abort` and leaves.
  Memory graph and logged graph both: `place None, records kept 1`. The model has 0.
- **Proof from the model**: my graph `graph_flow_logged_wide`, run 3, step 128, `follow`: `base` and `buf` differ in the
  world and on the line.
- **Effect**: no record is lost. The records stay in memory and in the store until the sender's next push. In a logged
  graph a full buffer of such records can also make that push wait for the store without need (L6).
- **It is older than this work**: `base-m2` has the same function, and `drasi-graph-runner` uses it today.
- As a trial I added `self.trimmed_inputs(graph, c)` at its end (taken out again): all 150 runs of the wide graph pass.

### 3. No process can start from a store. L4 and A16 hold only inside one process

- **Where**: `Logged::first` (`src/log.rs`) refuses a store that has data; `second_process` gives `Err(StoreIsNotEmpty)`.
  The only way back is `crash()` on the old object.
- `crash()` takes four things from memory that a real crash destroys: the Graph Time, `accepted`, `born` and the joints
  (which components are in the graph, and `on`). Only the joints are covered by LG5.
- `lib.rs` says in one sentence that this is not there. It is not among the engineer's eight questions, and questions 1 to
  3 are parts of it. Stage 7.4 of the plan needs it.

### 4. L6 at `process` has no test. Weak test for a rule that keeps data

Taking `require_pushes` out of `Flow::process` passes all 212 tests. A component in the middle would then drop records
that the store does not have. The code is right (`process_waits`: `WouldDropUnstored`). No example graph can reach it: 0
cases in the committed runs and 0 in my fresh runs of the unchanged graphs. My graph `logged_deep` reaches it 90
times, and catches the fault.

### 5. The recorded runs miss the crashes that matter. Weak test

Counted in the 16 committed files:

| Situation | Committed | Fresh, same graphs |
|---|---|---|
| `process` waits under L6 | 0 | 0 |
| A reduce waits under L6 | 0 | 14 |
| A crash after a component has a Source Time (`passed`) on disk | 0 | 13 |
| A crash with late records on disk | 0 | 0 |
| Joined graphs: a crash that takes a step back | 2 of 30 crashes | 25 of 1,724 |
| Joined graphs: a crash with a reader in error on disk | 0 | 0 |
| Joined graphs: a crash while an erasure is due | 0 | 0 |
| Joined graphs: a user's command, `begin`, `tick` | 0 | 0 (no example graph has them) |

**The half of the runs of `graph_flow_logged_stop` with a part of the steps** (`stepLate`): each step in them is a step
of the model, so they are valid runs. They have no crash. So "a reader is failed for its error, then a crash" (LG6) is
in no recorded run. One hand-written test covers it (`lg6_a_new_object_and_a_crash_do_not_end_the_error`), and it
is the only test that fails when `crash` keeps `failed_for_its_error`. My wide graph has 6 such crashes; they pass.

### 6. Faults that no test notices. Weak test

I put in 57 faults, one at a time. 48 were caught and 9 were not:

| Fault | Verdict |
|---|---|
| L6 guard out of `process` | Real gap, finding 4 |
| `lates` not stored | Real gap; `logged_deep` catches it |
| `lates` or `passed` comes back as 0 after a crash (two faults) | Real gap. A late record would be taken for one in time |
| `has` ignores the epoch | Real gap by reading: after a complete restart, the old epoch on disk would allow a push that drops an unstored record. My graphs do not catch it either |
| `has_all_of` ignores the epoch | Real gap; `logged_deep` catches it |
| The end of an error that waits for the store is not put in `behind` | Real gap: data would go on before the flow has followed (LG1) |
| `has_all_of` ignores the ends of the buffers | No fault: the same epoch and steps give the same ends |
| `awake` without `settled` | I found no case where it matters |

Eleven more were caught by one hand-written test only, and by no replay: a `since` kept after a crash, a write that misses a
new epoch, the mark of the old epoch's end, the reduce guard (two faults), the grow rule in L6, a crash that forgets
`behind`, a crash that keeps `failed_for_its_error`, a waiting `follow` that is not in `behind`, a full line that hides
that a component must fail, and a resize that notes no reader in error.

### 7. A step costs time for the whole graph and for the records that wait. Note

Release build, a store that does nothing, `ahead` 0, nanoseconds for one push (one run on a busy machine):

| Components | Records already waiting | Memory | Logged |
|---|---|---|---|
| 2 | 0 | 47 | 563 |
| 10 | 0 | 37 | 594 |
| 100 | 0 | 37 | 1,187 |
| 1,000 | 0 | 75 | 6,843 |
| 100 | 1,000 | 65 | 1,786 |
| 100 | 10,000 | 58 | 5,324 |

At 100 components it is about 1.2 microseconds, small beside a real write to disk. The second cause is easy to miss:
`Marks::advance` walks every record in a changed buffer to find the new ones, so a slow reader makes each push slower.
Reading from the end of the buffer would remove that. The payload is cloned once for each write; `lib.rs` says to use an `Arc`.

### 8. A reaction that is not named gets unstored records. Note

`Logging::reactions` is a list from the host. A reaction left out of it is given an unstored record with no word
(`unnamed_reaction`: `Ok(())` with 3 steps on the line). The model has the same constant, so this is no difference. It is the
one L3 mistake that the core cannot see. The engine should fill the list from the role of each component.

### 9. `make_runs.py` can leave old files behind. Note

With 400 samples Quint ran out of memory at one joined graph. The script stops there with an error, and the files of the
graphs after it stay as they were. Check its exit code.

### 10. `tick` after the store has failed. Note

`FlowError::StoreFailed` says that every action is refused with it. An action whose own guard is false says that reason
instead (a test expects it for `tick`). Harmless, but the text is not exact.

### 11. L5 is enforced nowhere in this crate. Note

The flow never sees an object that a host hands over, so the refusal must be made in stage 7.1.

## The engineer's eight questions

| | Answered by the model or the rules? | Is the code safe until the owner answers? |
|---|---|---|
| 1. Graph Time after a crash | Yes: the model keeps the time in memory. A new process cannot. I changed a copy of the model to take the time from `disk`: no rule broke in 120,000 random runs of six `lcg` graphs and 4,000 of one joined graph. That is no proof | Yes, inside one process |
| 2. `accepted` survives | Yes in the model: it stands for what the outside was told. A new process does not have it. The number that `disk` has (`made`) is the natural start, by A16 | Yes, inside one process |
| 3. `born` is not stored | **No.** The model keeps it across a crash, and LG5 does not list it among what the configuration store keeps. Guessing 0 in a new process would make every component begin again | Yes inside one process; it must be settled before finding 3 is closed |
| 4. A store that fails | No model has it | Yes. It refuses everything, and `crash` reads what the store really has |
| 5. An object exchanged in one step | No model joins it. LG2 covers a new object after none | Yes, it is refused and changes nothing |
| 6. Adding or removing in a logged graph | No model | Yes, it is not offered |
| 7. `resize` with the states | `lcg` has the resize (S8, L6, A14); no joined model does | Yes, by reading. No test runs it in a joined logged graph |
| 8. The whole graph waits when the line is full in `changed` | **Yes**: LG1, and the model's `step`, say that only `disk` goes on | Yes. But see finding 1 for a crash at that moment |

## What I checked and found right

- **Each action of `lcg.qnt`** has one function with the model's guards. A step on the line has the state, the positions and
  what was sent, whole. The order, the distance (`ahead`), `accept`, the reaction's three waits (A15), L6 at a push and at a
  reduce, and the crash (no half step, no new epoch, the same ids again, an unfinished load begins again) agree.
- **The replay compares everything**: the whole world, `disk`, each step on the line and `accepted` after every step, and it
  tries every call for its refusal. The fields left out of `disk` are those that A14 says are not stored.
- **The runs come from these models.** The four model files are the same as in `base-m2`. Fresh runs with seed `0x7a11`
  of all 16 logged graphs (2,622 of `lcg`, and up to 400 samples of each joined graph) all pass.
- **Harder graphs of my own pass**: `logged_deep` (300 runs, four steps ahead, two crashes, commands, a failure, a resize,
  late records) and `logged_late` (150 runs). The wide joined graph passes with the trial fix of finding 2.
- **Nothing is copied.** The two graphs share one set of actions. `L::LOGGED` is asked in `push_would_drop_unstored` (a
  shortcut) and in `GraphFlow` for the object, `born` and `behind`, where the two joined models differ.
- **The memory graph is unchanged.** The old test set of `base-m2` runs on the new source: 151 of 153 pass. The other two
  only read the tables in the text of `lib.rs`. All 245 tests of `drasi-graph-runner` pass.

## What I could not check

- I used the simulator only, so nothing here is a proof.
- A real store, and a real second process: neither exists yet.
- My patched-model run of question 1 on `graph_flow_logged_replace` was not read to its result.
