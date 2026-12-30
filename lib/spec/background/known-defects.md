# The 52 known defects, against the models

Each defect that the Computation Graph has had is put to the design models with one question: if the code followed the models, could this defect still happen? The list of the defects, with where each was found, is `scratch-results/known-defects-of-the-code.md`. The full table, one row for each defect, is `scratch-results/defect-replay.md`.

## The result

| What the models say about the defect | Number | Which |
|---|---|---|
| A rule forbids it, and a check fails when a model is made to behave that way | 33 | 2 to 7, 9, 11, 12, 15, 19, 22, 25, 27, 30 to 37, 40 to 43, 45 to 49, 51, 52 |
| A rule forbids it, and no check failed | 3 | 10, 38, 44 |
| The models cannot say it | 9 | 1, 13, 14, 16, 17, 18, 20, 23, 39 |
| The models allow it | 7 | 8, 21, 24, 26, 28, 29, 50 |

How sure the first line is: 6 of the 33 were run here (4, 11, 30, 36, 45, 46: the model was changed to make the fault, and the check failed). For 5 more (9, 27, 32, 40, 51) the broken-rule tests of the flow models make the same fault. The other 22 rest on reading the rule and the check.

Seven of the 33 rest on a model that is not accepted yet: 2, 3, 4, 43 and 45 on the join of the states with the flow, and 46 and the main part of 22 on DrasiLib as a unit.

## Forbidden, and no check failed (3)

- **10. A producer's failure is put on its readers.** A producer fails, and its readers that are started are stopped too. The rule is clear (what a producer does never changes the state of its subscribers), but every check still held. New check: one step changes one component. It is in the model of the states and in both joins.
- **44. An update of a query that waits for a missing source waited for ever.** No example graph updated a component that is Blocked, and no check said that a change ends. New: an example graph with `big-orders` Blocked behind an absent `orders`, and two checks about whole runs in both host models: every change ends, and the graph settles.
- **38. A load failed, and the query went on with incomplete data.** The flow models record a finished load only as "Ready", so they cannot tell a whole load from one that was cut. Still open: it needs a record, kept for the checks only, of which components hold whole starting data, in the two accepted flow models.

## The models cannot say it (9)

These are outside what the models describe. A model cannot catch them, and tests of the code must.

- Lengths of time and load: 23 (4,096 components stop at once and miss a time limit).
- The steps by which the graph carries out a change, and one-time instructions: 14, 16, 17, 18.
- How a load runs inside, and a bootstrap provider that fails: 1, 20.
- Delivery to the outside system: 13 (a reaction that retries a delivery is reported as failed), 39 (the outside got one delivery twice).

## The models allow it (7)

Five are deliberate: the design chose this behaviour.

- 24, 26, 28, 29: a sender waits for a slow reader, or for a reader that is still loading, once its buffer is full. The slow reader is logged.
- 50: a reaction that starts empty gets only what comes from then on.

Two are gaps: no rule says which behaviour is right.

- **8. A reaction that hangs.** A reaction no longer reads. Its sender is blocked, and a stop of the whole graph never ends. In the models a reader whose `stop` has not returned counts as still processing, so its sender waits for it. Every check that things finish assumes that every hook returns.
- **21. A stop of the whole instance leaves a Failed component Failed.** The model of DrasiLib as a unit does this. No rule says whether a stop of the instance should clear the failure.

## What this shows

- The rules cover the larger part of the history: 36 of 52 defects break a rule.
- A rule without a check that can fail is not enough: three defects broke a rule and passed every check. Two of the three now have a check.
- Nine defects are in parts that no model describes: the steps of a change, lengths of time, the inside of a load, and delivery to the outside.
