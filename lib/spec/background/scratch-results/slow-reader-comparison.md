# One slow reader and a join: the answers compared on a scratch model

Written on 2026-12-29 for question 1 of [validation-findings.md](../validation-findings.md). These files are scratch copies of `mcg.qnt`. They are not design models and are not part of `drasi-core/lib/spec`.

## The example

`left` (0) and `right` (1) feed `joined` (2). `audit` (3) reads `left` too. `email` (4) reads `joined`. Three changes from each source. Every buffer holds one record, except where a file name ends in `_big` (the buffer of `right` holds three).

A second example has two joins: `joined` (2) and `other` (3) both read `left` and `right`.

## The switches added to the copy

- `WAIT_CEASES`: true is today's rule (a sender that waits at a full buffer has ceased for its other readers). False: it has not ceased.
- `IDEAL_WINDOW`: the join waits for a source as long as it has changes to come. This takes away every late record that a short window causes, so that a late record can only come from the rule under test.
- `HOLD_FOR_WAITING`: the window of a join does not run while the sender that lags waits at a full buffer.

## Results

Each line: file, check, result of `quint verify --backend=tlc`, distinct states.

Today's rule, perfect window:

- `slow_b_big` `noComponentRestartsCompletely`: holds, 807,641. With this buffer nothing can restart.
- `slow_b_big` `noRecordIsLate`: violated. `fewerThanTwoLate`: violated. So records are late with no restart and no short window.
- `slow_b` `restartsAtMostOnce`: holds, 1,247,900. `noComponentRestartsCompletely`: violated in random runs.
- `slow_b` `inTheEndTheWorkIsDone`: holds, 1,247,900.

A sender that waits has not ceased, and the join waits for it (perfect window):

- `slow_a` `noRecordIsLate`, `noComponentRestartsCompletely`, `noReaderLosesItsPlace`, `noComponentIsHeld`: hold, 86,119.
- `slow_a` `inTheEndTheWorkIsDone`: holds, 86,119.

A sender that waits has not ceased, real window of one tick:

- `real_a1` (the join goes on after its window) `noComponentRestartsCompletely`, `noReaderLosesItsPlace`, `noComponentIsHeld`: hold, 946,826. `inTheEndTheWorkIsDone`: holds.
- `real_a2` (the window does not run while the sender is held back) `inTheEndTheWorkIsDone`: holds, 940,855.

Two joins on the same two senders, real window:

- `two_a2` `inTheEndTheWorkIsDone`: violated. The trace is in `two_a2-lock-up-trace.txt`: each source has pushed one record and waits, `joined` has processed the record of `left` and not that of `right`, `other` the reverse, and each join waits for the sender that the other join holds back.
- `two_a1` `inTheEndTheWorkIsDone`: holds, 38,433. `noComponentRestartsCompletely`, `noReaderLosesItsPlace`: hold.
- `two_b` `inTheEndTheWorkIsDone`: holds, 108,663.

## Not checked

- The answer "the join stays stopped until the sender has caught up" is not modelled.
- No example is larger than these two.
- With the real window the model's sources can be late by themselves, so late records were only compared with the perfect window.
