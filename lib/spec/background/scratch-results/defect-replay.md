# Replay of the 52 known defects against the design models

2026-12-28. Class A means that a named check fails if a model behaves as the defect did. Of the 33 A items, 6 were run here (4, 11, 30, 36, 45, 46). For 9, 27, 32, 40 and 51 the project's own list of broken-rule tests has a test of the same fault (its log says that all 48 `mcg` tests fail as expected). For 5, 37 and 41 it has a close one. The other A items rest on reading the models.

## Counts

| Class | Number | Defects |
|---|---|---|
| A. Forbidden and checked | 33 | 2, 3, 4, 5, 6, 7, 9, 11, 12, 15, 19, 22, 25, 27, 30, 31, 32, 33, 34, 35, 36, 37, 40, 41, 42, 43, 45, 46, 47, 48, 49, 51, 52 |
| B. Forbidden, not checked | 3 | 10, 38, 44 |
| C. Cannot be said | 9 | 1, 13, 14, 16, 17, 18, 20, 23, 39 |
| D. Allowed | 7 | 8, 21, 24, 26, 28, 29, 50 |
| E. Not about the design | 0 | - |

Seven A items rest on a model that is not accepted yet: 2, 3, 4, 43 and 45 (`graph_flow.qnt`), and 22 (its main part) and 46 (`drasilib_unit.qnt`).

## Each defect

| Id | What happened | Class | Rules | Model and check | Note |
|---|---|---|---|---|---|
| 1 | A reader held some starting streams while it waited for others; nobody finished loading | C | B2 (G7 for the result) | none | Left out: the order of the streams of a load. In the model a load opens all streams in one step. A stop for ever would fail `whenNothingMoreCanHappenTheWorkIsDone`, but this cause cannot be written. |
| 2 | A source waits in its start for its reader, the reader waits for the source | A | P4, G2 | graph_flow `theGraphComesToRest` | The source stays Starting for ever. Same mechanism as the run for 4. `component_state` now also has `theGraphSettles` (added during this work; not run here). |
| 3 | Producers first: a source waits in its start for readers that are not started | A | P4, G2 | graph_flow `theGraphComesToRest` | As 2. |
| 4 | A source waits in its start for a reader that has failed | A | P4, G2 | graph_flow `theGraphComesToRest` | Experiment. |
| 5 | A fresh reader without a bootstrap can never start | A | B1, A9 | mcg `whenNothingMoreCanHappenTheWorkIsDone` | A reader that never gets ready is not up to date. The broken-rule test for B1 is close to it. |
| 6 | Readers wait for a producer that was decided without being started | A | P4, P13 | component_state `everyWaitIsExplained` | The reader is held with no cause. The 5 s deadline is left out (time). |
| 7 | A reader waits 300 s for a source that failed to start; the reader is blamed | A | P4, P13 | component_state `everyWaitIsExplained` | The hold fails the check. The length of the wait is left out. |
| 8 | A reaction no longer reads; the model before it is blocked in a send; a whole-graph stop never ends | D | S3, F2, G4, P8 | none | Gap. A reader whose `stop` has not returned counts as processing, so its sender waits. No rule says what happens when that reader hangs. The checks assume that every reader goes on. |
| 9 | A producer stays blocked in a send to a stopped reader | A | S3 | mcg, lcg `aSenderWaitsOnlyForAReaderThatProcesses` | The existing broken-rule test "a sender waits for a reader that is switched off" shows it. For a reader that still runs and does not read, see 8. |
| 10 | A producer's failure is put on its readers | B | P4, G2 | missing | Experiment: for a started reader every check still holds. Only a reader that never started is caught (`documentedTransitions`). |
| 11 | A view of a Blocked query is shown Stopped and waits for nothing | A | P4, P13 | component_state `everyWaitIsExplained` | Experiment. |
| 12 | A bootstrap provider failed to build; its reader is Blocked for ever and nothing is to fix | A | P4, K2, P13, W3 | component_state `everyWaitIsExplained` | With the provider as a producer (K2). What a Running reader does while its provider has failed is left out. |
| 13 | A reaction that retries a delivery is reported as failed by start and shutdown | C | unit rule 4 | none | Left out: a delivery that is tried again while Running, and what a start or a shutdown returns. |
| 14 | A producer starts again before a new reader's connection is bound | C | A3, B2 | none | Left out: the steps of the controller and binding. In the design a late reader loads the state when it starts, so nothing is lost. |
| 15 | A cancelled creation is CreationFailed and keeps its object | A | P1, P2 | component_state `stateMatchesObject` | A later dispose from CreationFailed also fails `hooksOnlyWhereValid`. |
| 16 | A restart did not happen and was recorded as done | C | P9 | none | Left out: directives and the record that they are done. |
| 17 | A step was planned for a state that had moved on, and was refused as stale | C | - | none | Left out: how a change is planned and its steps. |
| 18 | One-time instructions ran a second time | C | - | none | Left out: directives. `aRequestIsAcceptedOnce` is about acceptance, not about carrying out. |
| 19 | A permanent failure is taken as passing and retried for ever | A | P8 | component_state `retriesWithinLimit` | For the graph's own retries. The retry of one delivery while Running, and the wrong class of the failure, are left out. |
| 20 | A provider's passing failure fails its reader for good | C | P8, A8 | none | Left out: the failure of a provider, and how its class reaches the reader. A8 speaks only of senders. |
| 21 | A stop of all skipped a query that had failed; it stayed in error | D | unit rule 3, P9 | none | Gap. In `drasilib_unit` a stop of the instance leaves a Failed component Failed. No rule says which is right. |
| 22 | A failed stop left other components running; paused producers stayed paused | A | unit rule 3, P8, P14 | drasilib_unit `runsOnlyInARunningInstance`; component_state `shutdownLeavesNoObject` | For components that are left running. A pause that is never ended is not checked: `theGraphComesToRest` excuses it. |
| 23 | 4,096 components stop at once and miss a time limit | C | - | none | Left out: lengths of time and load. |
| 24 | One slow reader holds the producer and the readers after it | D | S3, S4 | none | Deliberate: the sender waits for a slow reader and logs it. Sending to one reader after another is gone (C2). |
| 25 | A Blocked reader's full pipe stops a producer and its healthy reader | A | S3, A3, G1 | mcg `aSenderWaitsOnlyForAReaderThatProcesses`, `aReaderThatIsNotReadyHasNoPosition` | Also a part of graph_flow `theRulesOfTheFlowHold`. |
| 26 | One busy source fills a shared queue and holds the other source | D | C5, S3 | none | Deliberate: the order is by Source Time, and a sender waits when its own buffer is full. |
| 27 | Changes of two producers are taken in the order of arrival | A | C5 | mcg, lcg `theJoinTakesTheEarliestSourceTime`, `theJoinWaitsItsWindowForASenderThatLags` | Existing broken-rule tests. After the window a late record is allowed, marked and counted. |
| 28 | A source pauses while a new reader loads; the others wait | D | B5, S3 | none | Deliberate once the buffer is full. No check looks for a hold while the buffer has room. |
| 29 | A source holds all live output until the first load is done | D | B5, S3 | none | As 28. |
| 30 | After a restart the record of a lost place was gone; the reader went on with a hole | A | S3, B6, L1, L4 | lcg `aReaderGetsEachRecordOnceAndInOrder` | Experiment. In the memory graph every component starts again (M1). |
| 31 | A relay stopped before its first change; later changes never came through | A | A9, S3, S5, B7 | mcg, lcg `aReaderGetsEachRecordOnceAndInOrder` | The relay has a position from its start, or it restarts and so do its readers. |
| 32 | An output was confirmed though the reaction had not handled it | A | C2, A2, S3 | mcg, lcg `everyPositionIsInsideItsBuffer` | Existing broken-rule test for C2. |
| 33 | A change was skipped while a connection was being switched on | A | C2, B4 | mcg, lcg `aReaderGetsEachRecordOnceAndInOrder` | The lost record is caught. The race itself is left out (a message takes no time). |
| 34 | A re-read was dropped as repeats; the reader never caught up | A | B6, S2 | mcg, lcg `whenNothingMoreCanHappenTheWorkIsDone` | The result is caught. The design has no re-read: a reader restarts completely. |
| 35 | Another reader's re-read ended a wait wrongly | A | S2, B6 | mcg, lcg `whenNothingMoreCanHappenTheWorkIsDone`, `aReaderGetsEachRecordOnceAndInOrder` | A wait for ever and a hole are caught. A needless failure is not. |
| 36 | A change in mid delivery at a stop was not kept | A | A2, A11, S5 | mcg, lcg `aReaderGetsEachRecordOnceAndInOrder` | Experiment. |
| 37 | Live changes were processed during the load | A | B2, B4 | mcg, lcg `aReaderThatLoadsKeepsItsPosition`, `aReaderGetsEachRecordOnceAndInOrder` | The second check is for an overlap with the snapshot (existing test for B4). |
| 38 | A load failed and the query went on with incomplete data | B | B2, A8 | missing | Experiment: every check of `failure_chain` still holds. |
| 39 | The outside system got one delivery twice | C | - | none | Left out: what the outside system of a reaction gets again. No rule on the page speaks of it. |
| 40 | A component numbered its output from the start; its readers refused it | A | B7, A6, G6 | mcg, lcg `everyPositionIsInsideItsBuffer`; graph_flow `theRulesOfTheFlowHold` | Existing broken-rule test for B7. |
| 41 | A rebuilt query kept its old position; a new reaction got old results | A | B6, B1, A9 | mcg, lcg `aComponentThatStartsAgainHasNothingLeft`, `aReaderGetsEachRecordOnceAndInOrder` | Both directions. |
| 42 | A source added again waited for a stopped reader; the change never settled | A | P4, G6 | component_state `everyWaitIsExplained` | If the source waits inside its start: graph_flow `theGraphComesToRest`, as 4. |
| 43 | A change was lost while a reader was replaced | A | G6, B2, B4 | graph_flow `theRulesOfTheFlowHold` (`aReaderGetsEachRecordOnceAndInOrder`) | The switch to a staged object (`unit_change`) has no data in the model. |
| 44 | An update of a query that waits for a missing source waited for ever | B | unit rules 8 and 16 | missing | No instance updates a component that is Blocked behind an absent producer, and no unit check says that a change ends. |
| 45 | A removal of a producer waited for a stopped reader to read everything | A | P5, G5, T3 | graph_flow `everyStopReturns` | Experiment. |
| 46 | Old data stayed after a removal | A | P10, unit rule 13 | drasilib_unit `dataOnlyOfComponents` | Experiment. `component_state` checks only that data is kept, not that a removal erases it. |
| 47 | Settled was reported while components were still to start | A | P12, P13 | component_state `nothingToFixRunsWhatItCan` | The wrong name of a failure (store failure) is left out. |
| 48 | A removal was refused because of a host's component | A | T3 | graph_topology `removalNeverRefused` | Owners are left out, but the check holds for every reader. |
| 49 | A reaction named a query that did not exist; every later change failed | A | T1, T2 | graph_topology `refusedOnlyForItsOwnEntry`, `noSilentWait` | Supplied objects have no connections in the model. |
| 50 | A changes-only reaction went on after a rebuild; the outside kept old rows | D | B1, B7 | none | Deliberate: a component that starts empty gets only what comes from then on. Nothing sends deletes. |
| 51 | A component dropped its state and its readers were not reset | A | B7, A6, G6 | mcg, lcg `everyPositionIsInsideItsBuffer`, `aReaderGetsEachRecordOnceAndInOrder` | Existing broken-rule tests for B7. An update in place that drops state is left out. |
| 52 | A fresh reader held back its producer's reset; a restart request did not bring a component back | A | A3, P9 | mcg, lcg `aReaderThatIsNotReadyHasNoPosition`; component_state `fixIsAValidRequest` | A request that is accepted and has no effect is not caught. |

## B: a rule forbids it, and no check fails

- **A failure that spreads (10).** Missing: a check that a step in which one component fails changes the state of no other component (P4). The same check would cover a reader's failure that stops its producer, which was not run.
- **Starting data that is not complete (38).** Missing: a check that a component is Ready only after its load was completed (B2, A8). The model needs a mark, set only when a load ends well.
- **A change that never ends (44).** Missing in the unit models: a check that the status of a change becomes Settled, and an instance that updates a component which is Blocked behind an absent producer. No instance of `unit_change` has both connections and an update beside a removal, and `drasilib_unit` has no connections.

Parts of A items that no check covers: a pause that is never ended (22), a request that is accepted and has no effect (52), a needless failure of a reader (35).

## C: what the models leave out

- **Lengths of time and load:** 23, and the deadlines in 6 and 7.
- **The steps of the controller, planning and binding:** 14, 17.
- **One-time instructions and the record that they are done:** 16, 18.
- **How a load runs inside, and a provider that fails:** 1, 20, and a part of 12. A8 speaks of a sender that fails during a load. No rule says what a reader does when its named provider fails.
- **A delivery to the outside:** 13 (a retry while Running, and what start and shutdown return), 39 (the same delivery twice).

## D: the rules allow it

Deliberate:

- 24, 26: a sender waits for a slow reader (S3), and the slow reader is logged (S4).
- 28, 29: a sender waits for a reader that loads (B5). This is meant for a full buffer. No check fails if a sender waits earlier.
- 50: a component that starts empty gets only what comes from then on (B1, B7).

Gaps:

- 8: a reader that hangs. Its `stop` has not returned, so it counts as processing and its sender waits (`active` in `mcg.qnt`, and the drain in `graph_flow.qnt`). When the retries of that `stop` are used up, no rule releases the sender. The checks that a stop returns assume that every reader goes on, so they do not show this. Found by reading, not by a run.
- 21: a stop of the instance leaves a Failed component Failed (action `stop` in `drasilib_unit.qnt`). In `component_state.qnt` a stop request makes it Stopped. No rule says which holds for the instance.

## The experiments

Eight defects, nine changed models. Tool: `replay-work/mutants.py`, a copy that reads the models in `lib/spec`. Entries: `replay-work/mutants-<model>.json`. Output: `replay-work/run1.log`.

`component_state.qnt` was changed by other work during these runs (at 21:21). The change only adds checks about whole runs. The runs for 4, 10 and 11 used the new text. Those for 45 and 46 may have begun with either text. The runs were not repeated.

### defect 36: a stop drops the record in hand

Changed model: `mcg.qnt`. Replaced:

```
val y = if (x.phase.get(c) == "Loading") unplaced(x, c) else givenBack(x, c)
```

with:

```
val y = if (x.phase.get(c) == "Loading") unplaced(x, c) else { ...givenBack(x, c), done: x.done.keys().mapBy(k => if (k._3 == c) x.read.get(k) else x.done.get(k)), read: x.read }
```

Result as printed:

```
fails as expected  D36   switch_stop          aReaderGetsEachRecordOnceAndInOrder                                   55.8 s  defect 36: a stop drops the record in hand
```

### defect 38: a load that failed counts as complete

Changed model: `mcg.qnt`. Replaced:

```
val y = if (x.phase.get(c) == "Loading") unplaced(x, c) else givenBack(x, c)
```

with:

```
val y = if (x.phase.get(c) == "Loading") { ...givenBack(x, c), phase: x.phase.set(c, "Ready") } else givenBack(x, c)
```

Result as printed:

```
still holds        D38   failure_chain        allTheRulesHold                                                       60.2 s  defect 38: a load that failed counts as complete
```

### defect 30: after a crash nobody knows that a reader lost its place, and it goes on at the end

Changed model: `lcg.qnt`. Replaced:

```
{ ...z, since: ALL.mapBy(c => if (normal(z, c)) -1 else z.since.get(c)) }
```

with:

```
{ ...z, lost: Set(), placed: z.placed.union(z.lost),
      done: z.done.keys().mapBy(k => if (z.lost.contains(k)) end(z, portOf(k)) else z.done.get(k)),
      read: z.read.keys().mapBy(k => if (z.lost.contains(k)) end(z, portOf(k)) else z.read.get(k)),
      since: ALL.mapBy(c => if (normal(z, c)) -1 else z.since.get(c)) }
```

Result as printed:

```
fails as expected  D30   logged_failure       aReaderGetsEachRecordOnceAndInOrder                                   52.8 s  defect 30: after a crash nobody knows that a reader lost its place, and it goes on at the end
```

### defect 45: a producer leaves only when a stopped reader has read everything

Changed model: `graph_flow.qnt`. Replaced:

```
all { flow(c) == "Off", L::stopReturnsOf(c) }
```

with:

```
all { flow(c) == "Off",
      CONNECTIONS.forall(k => k._1 != c or not(F::w.placed.contains(k)) or F::w.done.get(k) == F::end(F::w, (k._1, k._2))),
      L::stopReturnsOf(c) }
```

Result as printed:

```
fails as expected  D45   graph_flow_stop      everyStopReturns                                                     161.2 s  defect 45: a producer leaves only when a stopped reader has read everything
```

### defect 46: a component removed before it is built keeps its old data

Changed model: `drasilib_unit.qnt`. Replaced:

```
disk: s.disk.exclude(Set(c)) }, "remove", Done)
```

with:

```
disk: if (node(c).active == 0) s.disk else s.disk.exclude(Set(c)) }, "remove", Done)
```

Result as printed:

```
fails as expected  D46   drasilib_unit_store  dataOnlyOfComponents                                                  52.9 s  defect 46: a component removed before it is built keeps its old data
```

### defect 4: the start of a producer returns only when its reader is Running

Changed model: `component_state.qnt`. Replaced:

```
comp(c).state == Starting,
      s' = after(
```

with:

```
comp(c).state == Starting,
      INPUTS.forall(e => e._1 != c or comp(e._2).state == Running),
      s' = after(
```

Result as printed:

```
fails as expected  D4    graph_flow_failure   theGraphComesToRest                                                   95.6 s  defect 4: the start of a producer returns only when its reader is Running
```

### defect 11: a reader of a Blocked producer is left Stopped

Changed model: `component_state.qnt`. Replaced:

```
def canAutoStart(c: int): bool = and {
```

with:

```
def canAutoStart(c: int): bool = and {
    producersOf(c).forall(p => comp(p).state != Blocked),
```

Result as printed:

```
fails as expected  D11   component_state_chain everyWaitIsExplained                                                 39.1 s  defect 11: a reader of a Blocked producer is left Stopped
```

### defect 10: a failure of a producer is put on its started readers

Changed model: `component_state.qnt`. Replaced:

```
withComponent(c, stopping({ ...comp(c), failure: disposition, damaged: damage })),
        Set(call(c, StopHook, comp(c).state, Abort)))),
```

with:

```
COMPONENTS.mapBy(d =>
          if (d == c) stopping({ ...comp(c), failure: disposition, damaged: damage })
          else if (producersOf(d).contains(c) and isActive(comp(d).state)) stopping({ ...comp(d), failure: disposition })
          else comp(d)),
        COMPONENTS.filter(d => d == c or (producersOf(d).contains(c) and isActive(comp(d).state))).map(d => call(d, StopHook, comp(d).state, Abort)))),
```

Result as printed:

```
still holds        D10a  graph_flow_failure   allTheRulesHold                                                      125.8 s  defect 10: a failure of a producer is put on its started readers
```

### defect 10: a failure of a producer is put on a reader that never started

Changed model: `component_state.qnt`. Replaced:

```
withComponent(c, stopping({ ...comp(c), failure: disposition, damaged: damage })),
        Set(call(c, StopHook, comp(c).state, Abort)))),
```

with:

```
COMPONENTS.mapBy(d =>
          if (d == c) stopping({ ...comp(c), failure: disposition, damaged: damage })
          else if (producersOf(d).contains(c) and comp(d).state == Stopped) { ...comp(d), state: Failed, failure: disposition }
          else comp(d)),
        COMPONENTS.filter(d => d == c or (producersOf(d).contains(c) and isActive(comp(d).state))).map(d => call(d, StopHook, comp(d).state, Abort)))),
```

Result as printed:

```
fails as expected  D10b  component_state_pair documentedTransitions                                                 45.8 s  defect 10: a failure of a producer is put on a reader that never started
```
