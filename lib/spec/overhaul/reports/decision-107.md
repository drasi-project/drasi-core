# Decision 107 in the models: what the model keeper reported (2026-12-31)

The brief is `../briefs/model-decision-107.md`. The text is in `lib/spec` since 15:55, and its last part (a start for a
component that is to run already) since 16:50. The choices that are not in the owner's words are in `../choices.md`,
"Decision 107 in the models".

## The question that came out of it, and its answer

`big-orders` is removed while two orders wait for it. Its reader `email` is told to finish at the same moment, so the
two results reach nobody. The models had it so. The code does not lose them: a run on 2026-12-31 showed that
`email` gets every result, because the graph drains the components of a change one after the other, senders first, before
it calls a `stop` (`controller/reconcile/execute.rs`). The owner answered on 2026-12-31 (`../../rules/decisions.md`, line 109): the
request says which way, and the default is that the component which is removed finishes first. So the patch below goes
into the models as the first part of `../briefs/model-decision-109.md`.

`decision-107-sender-first.patch`, beside this file, is the model of that default: **the component that is removed
finishes first**. Apply it with `git apply --directory=lib`. 261 lines are added and 52 removed in `component_state`,
`graph_flow`, `graph_flow_logged`, `unit_change`, the lists of broken-rule tests and `README.md`. It has 24 new checks
and one new instance, `graph_flow_remove_drain`, in which `email` gets both results.

What that model does:

| Case | Behaviour |
|---|---|
| The sender is at rest or not built when its removal begins | its reader is told to finish at once |
| Its `stop` failed, and the graph tries it again | the reader runs on |
| Its `stop` failed for good | the reader finishes and is Blocked, and the cause is that clean-up (the owner's fourth answer) |
| A sender and its reader leave in one definition | DrasiLib asks for the sender first, and for the reader when the `stop` of the sender is over |
| A whole chain leaves | one after the other from the top. Each waits only for the `stop` before it, not for the clean-up |
| A shutdown during it | everything stops at once, as today, and what the sender sends after that is not read |
| A join whose two senders both leave | it stops when the first has finished. By S1 it could process nothing later |
| A reader that fails or is stopped meanwhile | it is not started again, and what it had not read is lost |

One property becomes weaker in exactly the case of the question: `activeHasItsInputs` also accepts a sender that leaves
and whose `stop` still runs. Two others say when the same thing holds now (`aProducerThatLeavesBlocksItsSubscribers`,
`oneStepChangesOneComponent`).

The sentences on the rules pages that would change:

- P5: "A component that is removed finishes its work first, and its started subscribers run on meanwhile. When its `stop`
  has returned or has failed for good, each of them finishes its work, is stopped, and is Blocked. If it was at rest or
  not built, they stop at once. From the moment the removal begins, no subscriber is started. A subscriber starts again
  when the producer is in the graph again."
- G5, after "(S1)": "A component that is removed finishes its work first, and its started readers run on meanwhile (P5)."
  And "A reader that waits or is at rest when its sender is removed cannot finish".
- `drasilib-as-a-unit.md`, rule 15: "subscribers stop before their producers" is not true for a removal any more.
- The note under line 107 of `decisions.md`: "from the moment the removal begins".

With that answer one more question comes up. The `stop` of `big-orders` fails for good while it still has the two orders,
and it goes on with its work. `email` is at rest already, so it gets neither result and is pushed off the buffer.
Recommended: when a `stop` has failed for good, the graph takes nothing more from that component.

## Seen beside it

- In `drasilib_unit.qnt` and in the code, the apply of an all-or-nothing change builds a component whose creation had
  failed. In `unit_change.qnt` only a retry does.
- `lifecycleStillHolds` in `unit_change.qnt` lists 26 of the 36 state properties of `component_state.qnt`, and
  `README.md` says that all but one hold. Eight of the ten that are missing were tried in the simulator, and none failed.
- No declared instance of `graph_flow.qnt` has a removal that waits for a retry. In a probe all rules held.
- The older lines "differs today" in the header of `drasilib_unit.qnt` are out of date. They go with stage 6, step 14d.
- The simulator did not reach the witness `noStopEndsADrain` of `graph_flow_logged_drain_stop`, on the old and on the new
  text. The model checker decides it.
