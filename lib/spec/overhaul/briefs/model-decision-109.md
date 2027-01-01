# Decisions 109 to 111 in the models: how a change stops components, and four smaller answers

This brief is for the model keeper (plan, section 3.1). The owner's yes is given: it is in the lines 109, 110 and 111 of
`lib/spec/rules/decisions.md`. Read those three lines first, with his words.

The running example: `orders` sends to `big-orders`, which sends to `email`.

## What he decided

1. **109.** A request says how its change stops components: **drain-then-stop** or **stop**. Drain-then-stop is used when
   the request does not say. It holds for every component that the change stops.
2. **110.** A put-back builds a component again with its settings from before the change, when it could not be built
   before the change and the change had built it. (It replaces the third answer of line 107.)
3. **111.** (a) A shutdown after a failed clean-up of a removal still tells the component to erase its data. (b) A
   component whose removal failed stays when a part that it was built with leaves. (c) A start of a failed component whose
   sender is absent is accepted, and the component waits for the sender.

## The text that this step makes

One text for `lib/spec`, from these parts, each of which exists or is being made:

| Part | From |
|---|---|
| the text of `lib/spec` today | the checkout |
| drain-then-stop: a component that is removed finishes first, then its readers | `lib/spec/overhaul/reports/decision-107-sender-first.patch` |
| 110 | `decision-next-p2b.patch` |
| 111 a, b, c | `decision-next-p3a.patch`, `-p3b.patch`, `-p3c.patch` |
| stop: the second way of 109 | new, below |

## The second way: stop

| Case | Behaviour |
|---|---|
| A component is removed | its `stop` is called with `Abort` in the step that accepts the request. What waits for it is not processed |
| Its started readers | they are stopped with `Abort` in the same step, and are Blocked. What they had not processed of its output is lost. What they had not processed of another sender stays in that sender's buffer, and they keep their place there, as every reader that is stopped (A11) |
| A reader at rest, or not built | as with drain-then-stop: it is Blocked, and nothing starts it |
| A component gets a new object and keeps its data | the old object is stopped with `Abort`; it gives back what it had read and not processed, and the new object goes on with that record. Nothing is lost and nothing is processed twice (UF2) |
| A component that begins again | stopped with `Abort`, then as today |
| A resource leaves, and its users are disposed | stopped with `Abort` |
| The `stop` fails, and the graph or a person calls it again | as today |
| A put-back of an all-or-nothing change | it stops what it stops in the way of its change |

What stays as it is: a stop that a person asks for, a stop of the instance and a shutdown drain; a failure ends the work
at once; a drain has the time limit that it has today, which the models do not have.

Picked by the primary, for the owner's review (`choices.md`): a stop that has begun keeps its way when a later request
comes; the way is not stored, because after a new process there is nothing left to drain (A13).

## Where it goes

- `component_state.qnt`: the request to remove a component, and the request to remove the resource, have the way. Today
  `onlyAFailureAborts` says that every stop without a failure is a drain. By decision 109 it says: a stop is an abort after
  a failure and when the change says stop, and every other stop is a drain. That is the one property whose meaning
  changes; say so in its comment.
- `graph_flow.qnt`, `graph_flow_logged.qnt`: the same for the flow. The checks for drain-then-stop (`email` gets both
  results) stay for that way. New for stop: after the removal no reader works on a record of the removed component; a
  reader of two senders has its place at the other one still; every stop returns.
- `unit_change.qnt`, `unit_flow.qnt`: the change has the way, and each `stop` for an exchange, a removal or a put-back
  uses it. New in `unit_flow.qnt`: with both ways a component that keeps its data processes each record exactly once
  across an exchange and across a put-back.
- `drasilib_unit.qnt` and `dependency_wait.qnt`: the way changes no configuration and no wait. Say that in the header of
  the first one, and add nothing else for it.

Keep the number of states small: give each instance a constant with the ways that it allows, `{ drain }` for each
instance that exists, so that its result stays comparable, and both ways in a few small instances (a pair, a chain, a
join of two senders, one exchange that keeps the data). Name them, and say how many states the simulator met.

## Done means

- Each new behaviour: first a run that shows today's text does not have it, then the change, then a check for it, a
  witness that the case happens, and a broken-rule test.
- No property weaker than the decisions ask, no instance smaller, no changed expectation without its reason
  (`lib/spec/AGENTS.md`, Integrity).
- The simulator runs every instance that the text touches, as declared. Never the model checker. Every run with
  `nice -n 15` through `timed.py`, at most two at a time.
- `rules.py --check`, `pictures.py --check`.
- The sentences of the rules pages, whole, old and new: P5, G4, G5 and the table of sources in `computation-graph.md`;
  the rules 15 and 21 and a new rule 62 in `drasilib-as-a-unit.md` (the option, its default, and what each way does); the
  headers of the models; `lib/spec/README.md`.
- The list for the primary: which instances the model checker must run on the new text, in the order from short to long,
  with a guess of the time of each from `~/.drasi-overhaul/timings.tsv`; and which results of today stand, and why.

Stop and ask when the decisions leave a case open, with an example and what you would pick. Stop after 120 minutes and
report where you are. Hand back one patch against `lib/spec`, which applies with `git apply --directory=lib`.
