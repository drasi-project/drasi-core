# Two side tests for the change of the models to the rules for slow readers

Written on 2026-12-29. Each test ran two choices on a scratch copy of a model. Nothing here is a design model, and nothing here is in `drasi-core/lib/spec`. Every run was an exhaustive run of the checker. The lines of the runs are in `runs.txt` in each folder.

## 1. One start request or two for a reader that was stopped

The folder is `one-start-or-two`. Both copies are the join of the states with the memory graph, with the draft rule for a component that is in error.

- Choice A is the draft rule as the model has it. The graph fails a component that is Running and in error. A start request of the user ends the error.
- Choice B adds: a start request of the user for a component that is in error ends the error at once.

The examples: `orders` and `email` with a stop and a start of `email` and three requests, with a buffer of one record and of two; `orders` and `email` with a failure of `email`, with a buffer of one record and of two; the chain `orders`, `big-orders`, `email` with a failure.

| | A | B |
|---|---|---|
| Every rule of the join holds | yes, on all five | yes, on all five |
| Every stop returns, the graph comes to rest, a wait ends when its cause is fixed | yes, on all five | yes, on all five |
| A component can be Failed for its error | yes | yes |
| Each error that a start ended was shown as a failure first | yes, always | no: on four of the five an error ends and the component was never Failed for it |
| An error ends, the work is done, and the component was never Failed for its error | cannot happen | happens on four of the five |

What follows for A, and was not counted in a check: `email` is stopped, `orders` pushes it off, and the user starts it. The graph then fails it, so the user must make a second start request.

What the test does not show: which of the two a user wants. Both are sound.

### The owner's answer (2026-12-29)

He chose A (line 100 of the register): the reader is Failed first, and a second start request ends the error. It is rule G9 on the rules page, and the three joins have it.

## 2. A reaction that loses its place while `disk` is behind

The folder is `reaction-behind-disk`. Both copies are the model of the logged graph. They add a note for the checks: a reaction has lost its place, and `disk` did not have the oldest record that went, so the reaction was never offered that record.

- Choice A is the model as it is.
- Choice B adds: a push or a reduce that would drop a record that `disk` does not have waits for `disk`.

The examples: `orders` and the reaction `email`, with a buffer of one record and of two, and with `disk` one, two or three steps behind; the chain `orders`, `big-orders`, `email` with buffers of one record and `disk` one or two steps behind.

| | A | B |
|---|---|---|
| Every rule of the logged graph holds | yes, on all seven | yes, on all seven |
| In the end the work is done | yes, on all seven | yes, on all seven |
| A reaction can still be in error because it was slow | yes | yes |
| A reaction can process every record | yes | yes |
| A reaction loses its place for a record that `disk` did not have | yes, on two of the seven: a buffer of one record with `disk` two steps behind, and a buffer of two records with `disk` three steps behind | no, on none |

What the test shows about A: the loss happened only where `disk` may be more steps behind than the buffer holds records. It did not happen on the chain with these bounds.

What the test does not show: speeds, and what the wait for `disk` costs a sender under B.

### A stricter form of choice B (added later on 2026-12-29)

The owner described choice B as: `orders` waits until `disk` has the first record before it processes the second. With a buffer of one record that is choice B. With a larger buffer choice B lets `orders` push as many records as the buffer holds before `disk` has the first.

The stricter form was run as choice C, in the folder `C`: a component takes no step, and makes no buffer smaller, until `disk` has its last step. The examples and the checks are the same.

| | C |
|---|---|
| Every rule of the logged graph holds | yes, on all seven |
| In the end the work is done | yes, on all seven |
| A reaction can still be in error because it was slow | yes |
| A reaction can process every record | yes |
| A reaction loses its place for a record that `disk` did not have | no, on none |

What C costs: no component is ever more than one step ahead of `disk`, so a setting of more than one step for how far `disk` may be behind gives a single sender nothing. The same behaviour for the whole graph is already there without a new rule: set `disk` to be at most one step behind.

### The owner's answer (2026-12-29)

He chose choice B in the form in which it was run: the wait follows the size of the buffer. It is line 91 of the register and rule L6 of the rules page, and the model of the logged graph has it. Choice A and choice C are on the register's list of what was not chosen.
