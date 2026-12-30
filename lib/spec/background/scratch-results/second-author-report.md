# Second author: report

Models: copies of the eight models in `lib/spec`. Expectations: `expectations.md`, frozen before the models were read. My checks: `models/x_*.qnt`, logs `q_*.log`. Nothing outside the working folder was changed.

**The originals changed while I worked.** Everything below is about the versions that I copied at the start (`orig/`). Since then all models but `mcg.qnt` and `lcg.qnt` were changed, `graph_flow_logged.qnt`, `unit_flow.qnt` and `tutorial_graphs.qnt` are new, and the rules page was edited at 22:41 (section 12 has new text). I repeated F1 to F7 on a copy of 23:06 (`now/`): all seven are still there (R for F1, F2, F3, F5, F6, F7; S for F4). I did not test the new models.

How tested: **S** = one scenario that I wrote step by step, run with `quint test`. **R** = random simulator only, NOT exhaustive. **X** = every state of a small instance (TLC through `check.py`); it says nothing about bigger instances. **L** = an "it finishes" property, with fairness only on the system's own steps, on every state of a small instance. Reading = no run.

Sizes of the exhaustive instances: 2 to 4 components, 1 to 3 changes, buffers of 1 or 2 records, 0 to 2 requests, 0 to 2 failures.

## 1. DISAGREES

**F1. The put-back of a change starts a damaged object again (expectation 9; P3, U17).** `unit_change.qnt`, X.
- Page: "An object that a failure damaged is never started again."
- Model: `switchedNode` clears the mark `damaged`, so the old object comes back as a good one. The author's own check reads that mark, so it cannot see this.
- Trace: `big-orders` is Running and fails with damage -> Stopping -> Failed. An all-or-nothing change gives it new settings. The new object is staged, the change is applied, the switch makes the new object active and keeps the damaged one as staged. The time limit passes, the change goes back, the switch makes the damaged object active, state Starting.
- The pages contradict each other here: U54 says "switches back to that same object". A decision is needed.

**F2. An all-or-nothing change ends as applied although its own new object has failed (84; U55, U20).** `unit_change.qnt`, X.
- Page: "After a component has the settings of an all-or-nothing change, any failure of that component before the change ends puts the change back."
- Trace: `big-orders` is being created for the first time. A change gives it new settings. The creation returns, and the object has the new settings. It starts and fails -> Failed. Only now "apply" begins, and it records `big-orders` as "was Failed before". The change is then due to end as applied, with `big-orders` Failed.
- The same path starts a component with the new settings while the change is still being prepared, against U20 and U23 (X: 246 states to the first case).
- `drasilib_unit.qnt` does not do this (X, 29,547 states). The two unit models differ.

**F3. An all-or-nothing change that adds a waiting component ends at once (79; U33, U52).** `unit_change.qnt`, X.
- Page: a wait does not put the change back; it stays, and the time limit gives a change that waits its end.
- Trace: `orders` is not in the graph. A change adds `big-orders`, which reads `orders`. It is staged, applied, built, Blocked. The change ends as applied. The limit can no longer put it back, and U34 would let the removals of the same change begin.
- By reading, `drasilib_unit.qnt` keeps the change open while a part is missing. The two unit models differ, and the pages do not say whether Blocked counts as finished.

**F4. A cycle of six or more components is accepted (18; K6, T1).** `graph_topology.qnt`, S.
- `reach` follows paths of at most 5 connections. My rings of 2 to 5 components are refused; rings of 6, 7 and 8 are not.
- The author's check `noCycle` uses the same `reach`, so it cannot see this (the current version has a second check, `everyGroupHasAFirst`, that does not use `reach`; the fault itself is still there). This matters for bigger graphs.

**F5. Not every failure is retried (11; P8).** `component_state.qnt`, X.
- Page: "The graph retries a failed creation, a failure of a started component ... up to that number."
- Model: a failure marked `Terminal` is never retried. Trace: `big-orders` is added, Creating, the creation fails (`Terminal`) -> CreationFailed, and the graph is Settled with 0 retries.
- For the failures that the model calls `Retryable` the rule holds (X). The page does not know the two sorts.

**F6. "Pending" and "Blocked" are not the only states of a waiting component (25; W2, W3).** `dependency_wait.qnt`, X. Small.
- Trace for W3: `big-orders` reads an absent `orders`; its creation fails -> CreationFailed, with a finding that holds its start. The page says it is Blocked. For W2 the same with `disk` gone.
- The page needs "unless its creation failed".

**F7. A finding can come or go with a part that it does not name (21; D3).** `graph_topology.qnt`, X. Small.
- The finding "the scope does not provide it" names no part, and an identity provider that is added or removed makes it go or come. The author's check allows this case.

## 2. Agrees with the words, but look at it

**N1. A slow reader makes other components restart completely, with no failure and no command (S1, S3, C-3).** `mcg.qnt`, X.
- `left` feeds `joined` and the slow `audit`. `left` waits at its full buffer. `joined` is told that `left` ceased, and waits. `right` does not wait for a waiting reader, goes on, and `joined` loses its place. `joined` throws away its state and restarts, and so do its readers.
- It can happen twice to the same component (X), also in the diamond of the tutorials' kind: `orders`, `big-orders`, `rush-orders`, `all-orders`, when `big-orders` also feeds a slow `email` and buffers differ (once: X; twice: R). In a diamond with no slow side reader I found none (X, 3 changes).
- All models have a fixed number of changes. So no model can say whether this ever ends under a continuous stream. The cause is the word "waits" in S1: does a sender at a full buffer cease processing for its readers?

**N2. A record can be left unprocessed for good when two senders cease (S1, S2, G5; Q-4).** `graph_flow.qnt`, S.
- `left` stops; `joined` (starts empty, B1) waits. `right` pushes r1 and is then removed. `joined` is stopped and Blocked without r1. When `right` is back, `joined` takes its position after r1.
- G5 says a reader finishes the records logged before its sender ceased; S2 says `joined` waits. The pages do not say which wins.

**N3. The user's switch has no effect while a stop drains (G3, G4; Q-20).** `graph_flow.qnt`, S. The user puts the switch of `big-orders` off during Stopping, and the drain still processes the records. G3 allows it by its words.

**N4. A pause at a full buffer loses the place (Q-10).** `graph_flow.qnt`, S. An update in place of `big-orders` can so cost a complete restart of it and its readers.

**N5. After a crash `email` can get the same record again (L3, L4, A16).** `lcg.qnt`, X. It is always the same record with the same id. The pages do not say that this can happen.

## 3. Results for each expectation

| No. | Rules | Model | How | Result |
|---|---|---|---|---|
| 1, 5, 6 | P1, P6, W2 | component_state, graph_flow | X, L | AGREES |
| 2, 3, 17 | P4, G2 | component_state, graph_flow | X, S | AGREES |
| 4 | P5 | graph_flow | S, X | AGREES |
| 7 | P4, P6 | component_state | X | AGREES |
| 8 | P7 | component_state | X | AGREES |
| 9 | P3 | component_state, graph_flow | S | AGREES |
| 9 | P3 with a put-back | unit_change | X | DISAGREES (F1) |
| 10 | P3 | component_state | X | AGREES |
| 11 | P8 | component_state | X | DISAGREES (F5) |
| 12 | P9 | component_state | X (hooks only) | AGREES; the refusals after CreationFailed: by reading |
| 13 | P10 | component_state | reading | MODEL CANNOT EXPRESS IT (section 5) |
| 14 | P11, U57 | drasilib_unit (S), graph_flow (the subscriber) | S | AGREES in each alone; NOT TESTED joined |
| 15, 16 | P12-P14 | component_state | X, L | AGREES; that the named request is valid: NOT TESTED |
| 18 | K6, T1 | graph_topology | X (3 components), S (rings 2-8) | DISAGREES (F4) |
| 19, 20, 23, 24 | T1-T3, D1, K3 | graph_topology | X | AGREES |
| 21 | T4, D3 | graph_topology | X | DISAGREES (F7); connections alone AGREE |
| 22 | V1 | graph_topology | - | NOT TESTED by me |
| 25 | W2-W4 | dependency_wait | X | DISAGREES (F6); "every Blocked has a finding" AGREES; W4 NOT TESTED |
| 26, 27 | C2, A2, C5 | mcg | X | AGREES |
| 29 | C6 | mcg | reading | NOT TESTED on its own |
| 28, 30-46 | S1-S5, B1-B7, F2, A3-A13, M1 | mcg | S | AGREES |
| 47 | general correctness | mcg, graph_flow, lcg | X, R | AGREES |
| 48-50 | L2, L3, L4 | lcg | X | AGREES for "ahead" 1; for 0 only the data (47) was tested, R |
| 51-53 | A14-A16 | lcg | X | AGREES (see N5) |
| 54 | L3, finishes | lcg | L | AGREES |
| 55-62, 68 | G1-G6, P5, A8, B6 | graph_flow | S, X | AGREES |
| 63 | P6 with flow | graph_flow | X, L (2 and 3 components), R (3-5) | AGREES |
| 64 | S3 with a user stop | graph_flow | X, L | AGREES |
| 65 | U54, G6 | none | reading | MODEL CANNOT EXPRESS IT |
| 66 | G7 | graph_flow | X, R | AGREES |
| 67 | G8 | mcg | - | NOT TESTED |
| 69, 70, 73, 74 | finishes: stop, drain, rest, removal | graph_flow, component_state | L | AGREES |
| 71, 72, 76 | finishes: wait, load, work done | mcg | L | AGREES |
| 75 | shutdown ends | component_state | L | AGREES |
| 77 | a change ends | drasilib_unit, unit_change | L | AGREES (but see F2, F3 for how) |
| 78, 80, 81, 83, 85-89, 91, 92 | U2-U11, U17, U34, U47-U57 | drasilib_unit | S, and X for 80 | AGREES |
| 79 | U20, U22, U33 | drasilib_unit AGREES (S), unit_change | X | DISAGREES (F3) |
| 82 | U35, U36, U39, U40 | unit_change | reading | "never two started" follows from one state per node; "holds the data" MODEL CANNOT EXPRESS IT |
| 84 | U55 | unit_change | X | DISAGREES (F2) |
| 90 | U24, U25 | drasilib_unit | - | NOT TESTED |
| 93 | P4, U15 | component_state, graph_flow | S | AGREES |

Results from the simulator only: graph_flow with 3 to 5 components, all kinds of requests except shutdown, and 1 or 2 failures (500 to 800 runs each, no violation; 60 of 60 kept runs of each came to rest); mcg fan-in and diamond with failures (3,000 runs each); lcg at "ahead" 0 (10,000 runs).

"It finishes" is shown for small graphs with an end to the changes, requests and failures. I checked that my properties can fail: a false one is reported as violated in mcg, component_state, graph_flow and unit_change. One of my first checks of a change that ends failed in `drasilib_unit`; the cause was my fairness (a part of the outside came and went for ever). With fairness on the time limit it holds.

## 4. The pages

Contradictions, the important ones first (full list: `expectations.md`, C-1 to C-16):
1. P3 and U17 against U54: the damaged object (F1).
2. S1 "waits" against S3 and A4: is a sender at a full buffer one that ceased? (N1)
3. S1 and G5 against S2: two senders that cease one after the other (N2).
4. U55, first sentence against its second (F2).
5. G1 "only while Running" against G4, which processes in Stopping.
6. S5 "goes on from where it was" against G6 "a new object begins again": the page needs the word "damaged" to say which.
7. P10 keeps the saved state through a replacement; G6 throws the state away.
8. U14 and U15 (rebuild, order) against P4 and B7. R says that no order is needed; U is not corrected.
9. T1 and U8 "only a fault of its own entry" against a cycle, which other entries decide too.
10. S6 lists two cases and leaves out the switch, which G1 has. P6 "the one way to hold back a producer" forgets the full buffer.

Silences: does a new component that is Blocked count as finished in an all-or-nothing change; failures that are not worth a retry; a bootstrap provider that is absent, fails or never ends; what the old object does with its data after a put-back; start and stop requests during an open change; a record at exactly the time of the ceasing; what a pause does to a position; the plumbing states after a crash of a logged graph.

Undefined words: "start" and "stop" (a request, a command of the switch, or a hook), "damaged", "processing", "normal operation", "available", "place" and "position", "epoch", "slow", "saved state" against "state". P2 and P9 say "listed", and the lists are not on the page.

## 5. Rules with no real counterpart in the models

- **P10.** `saved` is only a mark set at the build and cleared at the removal. No step could break it, so the check cannot fail. The joined model does not join it with G6.
- **B3 with K2, P4, P5.** A bootstrap provider is never absent, never fails and always ends.
- **U35-U40, U54 with data flow.** The staged object, the switch and the data flow are in no model together in the versions that I tested (the new `unit_flow.qnt` is meant for this; not tested). U40 (two objects never hold the data at once) has no check at all.
- **T4 and P7 with data flow.** In the joined model a connection that does not fit is fixed for the whole run.
- **L1-L5 with G1-G8.** A crash or a logged graph is not joined with the states of the components in the versions that I tested. The new `graph_flow_logged.qnt` is meant for this; I have not tested it.
- **P11 with data flow.** The joined model has no change that is applied as a whole.
- **K6 beyond five connections** (F4).
- **U4, U12, U14, U15, U27, U32.** By reading: no step and no check that could break them.
- **"It finishes".** As I read them, the originals have such a property in `mcg.qnt` and `lcg.qnt`, and none in `component_state`, `graph_flow`, `unit_change` or `drasilib_unit`. I wrote and ran them for those four. The current versions of these four and of `dependency_wait` now have their own.

## 6. What I could not do

- Exhaustive "it finishes" on the larger `mcg` chain (803,470 states) ran out of time at 900 s. Its invariants hold on all these states, and the properties hold on the four smaller instances.
- No exhaustive run for the joined model with 4 or 5 components, nor for the bigger fan-in and diamond of `mcg`: simulator only.
- The joined model was not run exhaustively with a removal, a failure and a resource in one run.
- Expectations 22, 67, 90, and the parts marked above, were not tested.
- A continuous stream of changes (N1) is outside every model.
