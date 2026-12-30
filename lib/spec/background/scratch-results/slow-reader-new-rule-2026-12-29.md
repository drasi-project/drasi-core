# The slow-reader rule of 2026-12-29 on a scratch model

Written on 2026-12-29. The owner's rule is line 82 of `../../rules/decisions.md`: a sender does not wait for a slow reader, and a reader that is dropped off the end of an input buffer stays in an error state until someone restarts it.

These are scratch models. `base.qnt` is a copy of the flow model (`mcg.qnt`) with sources that push each change at its Source Time, so that only the graph can make a record late. `gen.py` adds the switches below and writes one file for each rule, graph and number of operator restarts. None of this is a design model, and nothing in `drasi-core/lib/spec` was changed.

## The rules that were run

| Name | Who a sender waits for at a full buffer | A reader that a push moves off a buffer |
| --- | --- | --- |
| r1 | Nobody. This is the owner's rule as written. | Error state, no restart by itself. Also a reader that was loading, and one that was waiting. |
| r4 | Nobody. | Error state if it was processing or loading. A reader that was not processing restarts by itself, as today. |
| r2 | Only a reader that still loads its starting data (line 71 kept). | As r4. |
| r3 | It waits only while no reader has taken the oldest record. That wait is a stop for its readers (line 67 kept). It also waits for a reader that loads. | As r4. |
| r5 | It waits only while no reader has taken the oldest record. That wait is not a stop for its readers. | As r4. |
| r0 | Every reader that still processes. This is the rule before line 82. | It restarts by itself. |

## The graphs

- fan: `left` and `right` feed `joined`, `joined` feeds `email`, and `audit` reads `left` too. Three changes from each source.
- two: `left` and `right` feed `joined` and a second join. Two changes from each source.
- dia: `orders` feeds `big-orders` and `rush-orders`, and both feed `all-orders`. Three changes.
- chain: `orders` feeds `big-orders`, which feeds `email`. Three changes.

Every buffer holds one record. The join waits one tick for a sender that lags. No command and no failure from outside.

## What the checks mean

- the rules hold: every other rule of the flow model (`allTheRulesHold`). The check that a push never moves a processing reader off is switched off for every rule but r0, because the new rule does that on purpose. "Whenever nothing more can happen, the work is done" asks it only of a component that is not in error and not below one.
- no record is late, no sender waits, nothing restarts by itself, no component loads twice: as named.
- the run ends: in the end the work is done (`inTheEndTheWorkIsDone`), with the same exception for a component in error and what is below it.

All results are exhaustive runs of the checker (TLC through `quint verify`), unless "random run" is written. A violated witness means that the model can do that thing.

## Results

### r1, the owner's rule as written

| Graph | Holds | Can happen |
| --- | --- | --- |
| fan | the rules hold, no record is late, no sender waits, nothing restarts by itself, no component loads twice (44,479 states); the run ends; no component is in error that was only waiting | a component is in error; a load is cut and the reader is in error; a component other than `audit` is in error; every component that is not a source is in error or below one (random runs) |
| dia | the same checks (5,055 states); the run ends | a component is in error that was only waiting: `all-orders` (exhaustive); the others as for fan (random runs) |
| two | the same checks, and no load is cut, no component waits for a sender (2,086 states); the run ends | a component is in error; all in error at once (random runs) |
| chain | the rules hold, no record is late, no sender waits (254 states) | a component is in error; all in error at once (exhaustive) |

With one restart by an operator (fan 170,824 states, dia 15,017 states): the rules hold, no record is late, no sender waits, the run ends, and the whole graph can be up to date again.

### The variants

| Rule and graph | Result |
| --- | --- |
| r4 fan | as r1 (44,479 states); the run ends |
| r4 dia | the rules hold, no record is late (5,059 states); the run ends; `all-orders` restarts by itself after it was pushed off while it waited (random run) |
| r2 fan | the rules hold, no record is late, no load is cut (546,504 states); the run ends; **a component restarts completely by itself**: while a reader loads, `left` waits, `joined` gets the notice and waits, `right` pushes `joined` off |
| r2 dia, r2 two | the checks hold (35,815 and 2,086 states); the run ends |
| r3 fan | the rules hold, no load is cut, never all in error at once (1,063,700 states); the run ends; **a record is late** |
| r3 dia, r3 two | the checks hold (53,405 and 3,567 states); the run ends |
| r5 fan | the rules hold, no record is late, nothing restarts by itself, no component loads twice, never all in error at once (179,434 states); the run ends; a component other than `audit` can be in error; a load can be cut |
| r5 dia | the rules hold, no record is late, never all in error at once (17,547 states); the run ends; `all-orders` restarts by itself after it was pushed off while it waited (random run) |
| r5 two | all checks hold (3,475 states); the run ends |
| r5 chain | the rules hold, no record is late, no component is in error, no load is cut, nothing restarts (486 states); the run ends; a sender waits |

The runner's lines are in `exhaustive-runs-1.txt` and `random-runs-1.txt` (the first batch) and below (the later runs):

```
n_r3_fan_0 invariant allTheRulesHold: [ok] No violation found | 1063700 distinct states | 64 s
n_r3_fan_0 invariant noRecordIsLate: Error: Invariant q_inv is violated. | 96447 distinct states | 11 s
n_r3_fan_0 invariant noLoadIsLost: [ok] No violation found | 1063700 distinct states | 51 s
n_r3_fan_0 invariant notAllInErrorAtOnce: [ok] No violation found | 1063700 distinct states | 53 s
n_r2_fan_0 invariant allTheRulesHold,noRecordIsLate,noLoadIsLost: [ok] No violation found | 546504 distinct states | 34 s
n_r2_fan_0 invariant noComponentRestartsCompletely: Error: Invariant q_inv is violated. | 11405 distinct states | 7 s
n_r1_dia_0 invariant noComponentInErrorWasWaiting: Error: Invariant q_inv is violated. | 3128 distinct states | 6 s
n_r1_fan_0 invariant noComponentInErrorWasWaiting: [ok] No violation found | 44479 distinct states | 9 s
n_r1_two_0 invariant noComponentInErrorWasWaiting: [ok] No violation found | 2086 distinct states | 6 s
n_r5_fan_0 invariant allTheRulesHold,noRecordIsLate,noComponentInErrorWasWaiting,noComponentLoadsTwice,noComponentRestartsCompletely,notAllInErrorAtOnce: [ok] No violation found | 179434 distinct states | 16 s
n_r5_fan_0 temporal inTheEndTheWorkIsDone: [ok] No violation found
n_r5_dia_0 invariant allTheRulesHold,noRecordIsLate,noComponentInErrorWasWaiting,noComponentLoadsTwice,notAllInErrorAtOnce: [ok] No violation found | 17547 distinct states | 7 s
n_r5_dia_0 temporal inTheEndTheWorkIsDone: [ok] No violation found
n_r5_two_0 invariant allTheRulesHold,noRecordIsLate,noComponentInErrorWasWaiting,noLoadIsLost,noComponentLoadsTwice,noComponentIsHeld,noComponentRestartsCompletely,notAllInErrorAtOnce: [ok] No violation found | 3475 distinct states | 7 s
n_r5_two_0 temporal inTheEndTheWorkIsDone: [ok] No violation found
n_r1_chain_0 invariant noComponentIsInError: Error: Invariant q_inv is violated. | 129 distinct states | 7 s
n_r1_chain_0 invariant notAllInErrorAtOnce: Error: Invariant q_inv is violated. | 125 distinct states | 6 s
n_r1_chain_0 invariant allTheRulesHold,noRecordIsLate,noSenderWaits: [ok] No violation found | 254 distinct states | 7 s
n_r5_chain_0 invariant allTheRulesHold,noRecordIsLate,noComponentIsInError,noLoadIsLost,noComponentRestartsCompletely: [ok] No violation found | 486 distinct states | 6 s
n_r5_chain_0 temporal inTheEndTheWorkIsDone: [ok] No violation found | 486 distinct states | 7 s
n_r5_chain_0 invariant noSenderWaits: Error: Invariant q_inv is violated. | 120 distinct states | 7 s
n_r5_fan_0 invariant onlyTheSlowOneIsInError: Error: Invariant q_inv is violated. | 567 distinct states | 6 s
n_r5_fan_0 invariant noLoadIsLost: Error: Invariant q_inv is violated. | 593 distinct states | 7 s
```

The random runs of r5 (`matrix.sh n_r5_fan_0 n_r5_dia_0 n_r5_two_0 n_r6_dia_0`) gave the same picture before the exhaustive runs.

## What these runs cannot show

- The model has no speeds. A reader is "slow" in it whenever some order of steps leaves it one buffer behind. So the runs show what can happen, not how often. That a burst is enough to drop a healthy reader, and that a buffer must hold what a sender pushes during one join window, are reasoned from the rule, not run.
- Every buffer holds one record. No larger buffer was run.
- The logged graph (`lcg.qnt`) was not run.
- The models of the states were not run: how "too slow" is recorded as a state of the component, and that the graph's own retries leave it alone.
- That a reaction loses the changes it missed when it is restarted completely is reasoned from the rule for a complete restart.
- The choice "the buffer keeps everything for a reader until its load is done" was not run.

## One trace for each consequence of r1 (added later on 2026-12-29)

The owner asked for the consequences step by step. `expand.py` writes three more instances of r1, and `trace3.py` prints a trace of the checker as the fields that change. Each trace is the shortest one, from an exhaustive run.

- Diamond, a reader that only waited is in error (`n_r1_dia_0`, `noComponentInErrorWasWaiting`): all four are loaded; `orders` makes change 2 before `big-orders` has taken change 1, so `big-orders` is in error; `all-orders` gets the notice and waits; `rush-orders` processes changes 2 and 3; its second record pushes `all-orders` off; `all-orders` is in error.
- Chain, a load is cut (`n_r1_chain_0`, `notAllInErrorAtOnce`): `big-orders` loads from `orders`; `orders` makes changes 1 and 2; `big-orders` is in error during its load, and `email` is below it.
- Chain, only `email` is in error (`x_chain`, `emailAloneIsNotInError`): all are loaded; `big-orders` processes change 1 and its record is in its buffer; `email` has not taken it; `big-orders` processes change 2; `email` is in error. `big-orders` and `orders` go on.
- Join, both readers of `left` are in error (`x_fan`, `notBothReadersOfLeftInError`): `joined` and `audit` are loaded; `left` makes change 1; `right` makes change 1; `left` makes change 2 before either reader has taken change 1; both are in error; `email` is below `joined`.
- Join with `right` stopped and started again (`x_fan_stop`, commands "stop" and "start" for `right`): `right` is stopped; `left` makes change 1; `joined` gets the notice and waits; `left` makes change 2; `joined` is in error and only waited; `right` is started again; `joined` is still in error. The other rules hold in this instance too.

```
x_chain invariant emailAloneIsNotInError: Error: Invariant q_inv is violated. | 251 distinct states | 6 s
x_fan invariant notBothReadersOfLeftInError: Error: Invariant q_inv is violated. | 1050 distinct states | 7 s
x_fan_stop invariant joinedIsNotInErrorAfterRightIsBack: Error: Invariant q_inv is violated. | 3931 distinct states | 6 s
x_fan_stop invariant allTheRulesHold,noRecordIsLate,noSenderWaits: [ok] No violation found (30363ms). | 591933 distinct states | 36 s
```

The state model (`component_state.qnt`, read and not run): the graph retries by itself only a failure that is marked retryable (P8). A start request for a failed component starts the same object again (P9). So "too slow" fits as a failure that is not retryable.

## Runs for "the simplest set of rules" (added later on 2026-12-29)

The owner asked for the simplest set of rules that works (line 83 of the register). Two sets are general, with no rule for one situation:

- r1: the rule as written, the same for every reader. A sender never waits. A reader that had not taken the record that leaves is in error until a person starts it.
- r5: r1 with one guard. A sender waits while none of its running readers has taken the oldest record.

More runs of r1 (`expand.py`, `expand3.py`), exhaustive:

- The join with `right` stopped and started again: the rules hold, no record is late, no sender waits (591,933 states), and the run ends.
- The join with one failure of `joined`: the same (476,989 states), and the run ends.

More runs of r5 (`expand2.py`, `expand3.py`), exhaustive:

- The join with `right` stopped and started again, two changes from each source (262,438 states): the rules hold, no component that only waited is in error, and the run ends. **A record is late.** The trace: `audit` loads from `left` and is its only reader; `left` makes change 1 and waits with change 2; `joined` starts and loads, and `left` goes on; `right` makes its change 2; `right` is stopped; `left` makes its change 2, later than its Source Time; under the single rule `joined` processes the change of `right` that was logged before the stop, and waits; `right` is started; `joined` takes change 2 of `left`, and it is late. The same check fails on the instance with three changes.
- A tee (`left` feeds `joined` and `audit`, `joined` feeds `email`, five changes; 91,094 states): the rules hold and no record is late. `joined` can be in error while its record is in its buffer and `email`, which is loaded, has not taken it. The model has no speeds, so it cannot say that `email` was the cause.

Three checks of the last point had a wrong condition: they asked for a record "made" by `joined`, and the model counts that only for a source. They could not fail, and they are not results (`joinedIsNotInErrorWhileEmailIsBehind`, `joinedIsNotInErrorWhileItWaitsForEmail`, `joinedIsNotInErrorAfterItMadeARecord`).

```
x_fan_stop temporal inTheEndTheWorkIsDone: [ok] No violation found (105427ms). | 591933 distinct states | 112 s
x_fan_fail invariant allTheRulesHold,noRecordIsLate,noSenderWaits: [ok] No violation found (24451ms). | 476989 distinct states | 30 s
x_fan_fail temporal inTheEndTheWorkIsDone: [ok] No violation found (82746ms). | 476989 distinct states | 89 s
x5_fan_stop_small invariant allTheRulesHold: [ok] No violation found (13254ms). | 262438 distinct states | 19 s
x5_fan_stop_small invariant noRecordIsLate: Error: Invariant q_inv is violated. | 93446 distinct states | 11 s
x5_fan_stop_small invariant noComponentInErrorWasWaiting: [ok] No violation found (11323ms). | 262438 distinct states | 17 s
x5_fan_stop_small temporal inTheEndTheWorkIsDone: [ok] No violation found (47297ms). | 262438 distinct states | 53 s
x5_fan_stop invariant allTheRulesHold,noRecordIsLate,noComponentInErrorWasWaiting: Error: Invariant q_inv is violated. | 208634 distinct states | 17 s
x5_fan invariant emailIsNotInError: [ok] No violation found (8112ms). | 179434 distinct states | 14 s
x5_tee invariant allTheRulesHold,noRecordIsLate: [ok] No violation found (3598ms). | 91094 distinct states | 10 s
x5_tee invariant joinedIsNotInErrorWithARecordEmailHasNotTaken: Error: Invariant q_inv is violated. | 4253 distinct states | 7 s
```

Another system with the guard of r5: the best-effort multicast sink of Project Reactor (`SinkManyBestEffort.tryEmitNext`, source read on 2026-12-29). It reports success when at least one subscriber took the value, and the slow subscribers miss it. It reports an overflow to the producer only when no subscriber took it.

## The owner's idea: a sender that waits tells its readers the Graph Time of its last record (added later on 2026-12-29)

His words: "what about if when a sender identified that it had a slow reader that it was about to lose, it waited and sent out the same wait@graph-time message that the graph sends when a component fails. the graph time it would use would be the most recent message it put in its buffer".

`gen2.py` reads the `n_r0_*` instances that `gen.py` writes and adds three switches: each record has its own Graph Time; a sender that waits gives the Graph Time of its most recent record; a sender waits also for a reader that waits under the single rule. The rules that were run:

| Name | Who a sender waits for | The Graph Time in the notice of a wait | A reader that is pushed off while it waits |
| --- | --- | --- | --- |
| p1 | every reader that still processes: his idea | of the sender's last record | error |
| p0 | the same: the rule before line 82 | of the moment the wait began | starts again by itself |
| c1 | only its last running reader (choice C) | of the sender's last record | error if it was processing |
| c0 | only its last running reader (choice C) | of the moment the wait began | error if it was processing |

Results, all exhaustive:

| Rule and graph | Result |
| --- | --- |
| p1 chain | the rules hold, no record is late, no component is in error (605 states) |
| p1 two | the same (11,666 states) |
| p1 dia | the same (165,320 states); the run ends |
| p1 fan | the rules hold (2,687,384 states); **a record is late**; **a component is in error that only waited**; the run ends (small instance) |
| p0 fan | the rules hold (3,133,736 states); **a record is late** |
| c1 fan | the rules hold (980,097 states); **a record is late** |
| c0 fan | the rules hold, no record is late (1,002,173 states); with `right` stopped and started (small instance) **a record is late** |

The trace of the late record in p1 fan: `left` waits for `audit`, and `right` makes its change with Source Time 4. `audit` processes, `left` goes on and logs its change with Source Time 3, after the change of `right`. `left` waits for `audit` again and gives the Graph Time of that record. `right` waits for `joined` and gives the Graph Time of its record, which is the earlier one. By the single rule `joined` processes what was logged before the earlier time: the change of `right` with Source Time 4. Then it gets the change of `left` with Source Time 3, and it is late.

The trace of the component in error in p1 fan: `left` waits for `audit` and tells `joined`; `joined` has nothing that was logged before that time, and waits; `right` makes a change, `joined` has not taken the one before, and `right` pushes `joined` off.

One change to the scratch model for this idea: with the Graph Time of the last record, a reader can hold in its inside buffer a record that is newer than a notice. I let it give that record back, so that it can take an older record of another sender. Before that change the model stood still in the join and in the diamond (`idea-runs-1.txt`); after it the rules hold (`idea-runs-2.txt`).

Not run to the end: the variant where a sender waits also for a reader that waits under the single rule (p3). It breaks the rule that a sender waits only for a reader that processes, by design, and I did not take that check out.

## The three rules with buffers that change size (the owner's decision of 2026-12-29, register lines 84 to 88)

His words: "i want to take the three-rule set and add the following things to enable real-world mitgation options", and then four things: a sender can know where each reader is and how fast it processes; a component can make a buffer larger or smaller at any time; a sender can check before a push whether a reader would be lost, and make the buffer larger first; the graph has logic that identifies slow readers.

`gen3.py` reads the `n_r1_*` instances (the three rules) and gives each buffer a size that its component can change. The instances:

| Name | What a component does with the size of a buffer |
| --- | --- |
| g0 | nothing: the three rules alone, a buffer of one record |
| g1 | each time a push would lose a reader, the sender makes the buffer one record larger first (up to six, which is more than any run needs) |
| g2 | at any time, larger or smaller (one or two records, two changes in a run); at a reduce the oldest records go, and a reader that was not past them is in error |
| g3 | the same, but a reduce is refused while the buffer holds more than the new size |

Results, all exhaustive (`size-runs-1.txt`, `size-runs-2.txt`):

| Instance | The rules | A record is late | A component is in error | The run ends |
| --- | --- | --- | --- | --- |
| g0 join (44,479 states), diamond (5,055) | hold | never | can be | (run before, as r1) |
| g1 join (304,373), two joins (4,335), chain (533) | hold | never | never | |
| g1 join, `right` stopped and started (5,903,526) | hold | never | never | yes (small instance, 314,406) |
| g1 diamond (29,875) | hold | **can be** | never | yes |
| g2 join (498,834), two joins (12,406), chain (1,432) | hold | never | can be; a reduce can cause it | yes (small join, 81,141) |
| g2 diamond (63,176) | hold | **can be** | can be | yes |
| g3 join (469,906), two joins (12,107), chain (1,386) | hold | never | can be; a reduce never causes it | yes (small join, 78,202) |
| g3 diamond (60,799) | hold | **can be** | can be | yes |

The owner chose the rule of g2 for a reduce on 2026-12-29 (register line 89).

Witnesses: a buffer grows in g1 (`noBufferGrew` violated), a reduce happens in g3 (`noBufferIsReduced` violated), a reduce puts a reader in error in g2 (`aReduceLosesNoReader` violated) and never in g3.

### The late record in the diamond comes from the size of the buffer, not from a change of size

Every run before this section had a buffer of one record. Two more instances have a buffer of two records on every port and no change of size:

| Instance | The rules | A record is late |
| --- | --- | --- |
| the three rules, diamond, buffer of two (`g0_dia_size2`, 9,326 states) | hold | **can be** |
| the rule before line 82 (a sender waits), diamond, buffer of two (`r0_dia_size2`, 40,984 states) | hold | **can be** |

The trace (g1 diamond; the others are the same): `orders` makes change 1. `big-orders` reads it and does not process it yet. `orders` makes change 2, and both changes are in its buffer. `rush-orders` processes change 2 and sends its record. `all-orders` waits its window for `big-orders`, then processes the record of `rush-orders` (Source Time 2). `big-orders` now processes change 1 and sends its record (Source Time 1). At `all-orders` it is late.

So this corrects the sentence "no record is late" for the three rules in the sections above: it holds for a join that two sources feed, at every size that was run. At a join below two components that process at different speeds it held only because, with a buffer of one record, the slower component is put in error before its record can come late. With a larger buffer the slower component stays, its record comes after the window of the join, and it is delivered late and counted. The same happens under the rule before line 82. The model has no speeds: it shows that the late record can happen, not how often.

Not run: speeds, the logged graph, a reduce on a graph with a stop or a failure, and any model of the states.
