# A model change that the owner decided: four answers on requests for one component and on a put-back

This brief is for a model keeper (plan, section 3.1). The owner's yes is given: it is line 107 of
`lib/spec/rules/decisions.md`. Read that line first, with the four situations and his answer.

The rules pages already say the four answers (`rules/computation-graph.md` P5, P9, P13;
`rules/drasilib-as-a-unit.md` rules 6 and 21). The models do not behave that way yet, and `rules.py --check`
does not see the difference. Until this brief is done, the page is ahead of the models in these four points.

## The four answers, and what each model says today

The running example: `orders` sends to `big-orders`, which sends to `email`.

1. **A start after a failed creation is refused, and the answer names the retry.**
   `drasilib_unit.qnt`, action `requestStart`: a component that is `CreationFailed` and not supplied becomes
   `Pending`. Change it: the request is refused, as it is for a supplied component. `requestRetry` stays the
   way out. Do NOT change the action `start` of the whole instance: the decision is about a request for one
   component.
   The code already refuses (`RequestRefused`, the answer names `retry_component`).
2. **A request for what is already so is answered with success, and nothing happens.**
   `drasilib_unit.qnt` already says this. `component_state.qnt` refuses, because no request action is
   valid in those states. Add the two requests there, with no hook, no change of state and no change of
   `toRun`: a start for a component that starts or runs and is to run; a stop for a component that is at
   rest (Stopped or Blocked) or not built yet and is not to run. A start while a stop is under way
   (the component drains or stops) is NOT "already so": leave that case as it is. Extend the property for
   rule P9 (a request is valid only in its listed states); do not weaken it. `conformance.py` reads the
   table of the changes of state from this model: a request that changes nothing adds no line to it.
   The code refuses today (`Fix::NotNeeded`): it changes after the model (step "the code for answer 2" in
   `START-HERE.md`).
3. **After a put-back, a component that could not be built before the change is as it was.**
   `unit_change.qnt`, `putBack`, already says this. `drasilib_unit.qnt`, `putBack`, builds the component
   again. Change it: the component is still `CreationFailed` with its failure, and a retry is the way out.
   The code already does this.
4. **While the removal of a sender waits for a retry, its reader is Blocked, and the cause names the
   clean-up of the sender.**
   `component_state.qnt`, `lostInput` and `canStart`: a reader loses its input only when the sender has
   left the graph (`isPresent`). Change it: the reader loses its input from the moment the removal of the
   sender begins, and stays Blocked while the removal waits. Find how the model marks a component that is
   leaving, and read every property that uses `isPresent`, `lostInput` or `canStart` (P4, P5, P7, P13, W3).
   The cause that the model names for the reader must be a request that is valid (P13): the retry of the
   sender's clean-up.
   The code already does this.

## What to do

- Work in a copy of `lib/spec` (a git worktree is the simple way). Change only what the four answers need.
- For each answer: show with the simulator (`quint run`, fixed seeds) the state that the model reaches
  today and should not, then make the change, then show that the state is gone.
- Add for each answer a check that states it (an invariant or a witness in the form the model uses), so
  that no check holds because the case never happens, and a broken-rule test in `mutants/` where the
  model has them.
- Correct the header of each changed model and its list of where DrasiLib differs.
- Weaken no property, shrink no instance, change no expectation (`lib/spec/AGENTS.md`, Integrity).
- A second decision that you need from the owner: stop there and say which, in plain words.

## Checks that the primary runs afterwards

- `python3 lib/spec/check.py --filter component_state` and `--filter drasilib_unit` (one run of the model
  checker at a time; each takes about 20 minutes on 18 processors).
- `python3 lib/spec/mutants.py component_state` and `python3 lib/spec/mutants.py drasilib_unit`.
- `python3 lib/spec/rules.py --check`, `python3 lib/spec/pictures.py --check`.
- `python3 lib/spec/conformance.py` against the code: it must still pass with no new line in
  `lifecycle_differences.tsv`.
- The replay of the unit model (`lib/tests/management/unit_replay.rs`) reads recorded runs of
  `drasilib_unit.qnt` (`unit_runs/make_runs.py`): make the runs again and take the rows for these four
  cases into the replay.

## Hand back

The patch; each changed sentence, definition and property with its reason; the new checks by name; your
runs (instance, seeds, result); what you could not confirm.
