# A model change that the owner decided: a reader takes its place only when each of its senders has an object

Your name is `mc1`. You change the design models of DrasiLib's Computation Graph in a SCRATCH COPY, and you
prove the change with the simulator. The primary agent applies your result to the repository and runs the model
checker (TLC) there. You never write in a repository.

## Where you work

- Your copy of the model folder: `<work>/.overhaul/scratch/mc1/spec`
  (a copy of `drasi-core/lib/spec` made at 23:35 on 2026-12-30). Change files only there.
- The same folder unchanged, for your final patch: `.overhaul/scratch/mc1/spec-before`. Never change it.
- Your notes and results: `.overhaul/scratch/mc1/` (beside the two folders).
- Read only: `<work>/drasi-core` and
  `.overhaul/scratch/model-picks/` (an engineer's earlier scratch work on this question: `q2-c.patch` is the
  change for this choice on `graph_flow.qnt` and `graph_flow_logged.qnt`; it still applies to today's files;
  `log/` has his runs).
- The simulator only: `quint run` (Quint 0.35.0 is on PATH), fixed seeds, ONE run at a time (other engineers
  build on this machine). Never `check.py` without `--list`, never TLC or Apalache, never `mutants.py` if it
  starts the model checker (read it first). `rules.py --check` and `pictures.py --check` you may run in your copy.
- You install nothing, commit nothing, and stop no process that you did not start.

Read first, completely: `spec/AGENTS.md` (the integrity rules bind you), `spec/README.md`,
`spec/rules/computation-graph.md` (all of Part 3, and B1 to B7, S3, G4 to G9), the last 20 lines of
`spec/rules/decisions.md` (its form), then `graph_flow.qnt`, `graph_flow_logged.qnt`, `unit_flow.qnt`,
`tutorial_graphs.qnt`, and how `check.py` declares the instances, the properties and the witnesses of each.

## The decision

The fault that started it. In `graph_flow.qnt` every new object of a component begins again (`follow`:
`o == "new"` gives `begunAgain`), the first object too, and each reader that has a place on it loses the place
and restarts completely. A reader that starts empty (`bootstrap: none`) can take its place before its sender
has ever had an object. So when `left` is built for the first time, `joined` (reads `left` and `right`, starts
empty, already works on `right`) restarts completely and throws away what it has from `right`. With two such
readers of one sender, `oneChangeDisturbsOnlyWhatReadsIt` breaks with no request from anyone. Random scripts on
the Rust flow core found it (the ignored test "finding 3" in `graph-flow/tests/flow/random_states.rs`), and the
simulator repeats it on a scratch graph (two readers of one source, `NO_BOOTSTRAP = {1, 2}`, seed 0x44662).
As far as the primary agent knows, no example graph of the checks has this case: confirm it.

The owner's decision, 2026-12-30, in his words: "i think the real answer is C, audit hasnt started doing
anything so shouldnt need to restart, it has no place" and then "take c."

The rule: **a component that does not load its starting data from its inputs takes its place on its inputs
only when each of its senders has an object. Until then it reads nothing, also from a sender that runs, and
the graph names the cause of the wait.** Nothing else changes: a later new object of a component that lost its
data still begins again, and its readers restart (G6). The price, which the owner knows: a reader of two
senders waits until both have an object.

Use the form of the scratch patch: "has an object" is `g.live.contains(d)` (an object now), not "has had an
object once". Say in your report, in two sentences and in the words of the running example, one case in which
the two forms differ and what a user sees in each.

## What to do

1. **The fault as it is today.** On the unchanged models, show the break with the simulator on two graphs of
   yours: two readers of one source that start empty; and `left`, `right`, `joined`. Keep the seeds.
2. **`graph_flow.qnt` and `graph_flow_logged.qnt`.** Apply `q2-c.patch` and read every line of it against
   today's files (the patch is older than the change that made a stop valid during a drain).
   - `busyFlow` repeats the list of steps of `F::busy` by hand. Make that safe against drift: either build it
     from what the flow model already gives, or add an invariant that the two agree whenever no component
     waits for an object, so that the checker finds a step that one list has and the other lacks.
   - Every property whose text changes (the patch moves `theFlowNeverStopsByItself`, `atRest`,
     `noDrainIsStuck`, `quiet`, `flowIsBusy` from `F::busy` to `busyFlow`): say for each, in one line, why it
     still says what its comment says, or change the comment to what it now says. A property that would only
     hold for an empty reason is a finding, not a fix.
   - The wait must have a cause that the graph names (the rule that every wait has a named cause, and its
     property). Read how that property judges a component that is Running with its switch on and has no place
     yet. If the new wait is outside it, bring it inside: the cause is the sender without an object. Do not
     weaken the property.
3. **`unit_flow.qnt`.** Its `dataStep` has `F::begin` and `F::finishLoad`, and its `follow` begins a new
   object again. Show whether the same fault is there (a reader that starts empty, the first object of its
   sender, a staged object, a switch, a put-back). If it is, make the same change there, with "has an object"
   as that model has it; a staged object takes no part in the flow.
4. **`tutorial_graphs.qnt`** and the long runs of `simulate.py`: do they still do their work? A graph in which
   a reader now never begins, because a sender never gets an object, is a finding to report.
5. **Checks for the rule itself**, in each model that you change:
   - an invariant that states the rule (no component takes its place while a sender of it has no object), and
     its direct consequence (the first object of a sender restarts no reader);
   - witnesses that the new wait is reached and that it ends (the reader begins once every sender has an
     object), so that no check holds because the case never happens;
   - an example instance with the fault's graph (two readers of one source that start empty) in the list of
     `check.py`, with `oneChangeDisturbsOnlyWhatReadsIt` on it. Show with the simulator that this instance
     breaks the property on the unchanged model and holds with the change;
   - a broken-rule test in `spec/mutants/` in the form that folder uses: the guard removed must break a check.
6. **The words**, in your copy:
   - the header of each changed model (its list of rules, and its list of where DrasiLib differs: the code
     does not follow this rule yet);
   - `rules/computation-graph.md`: the rule in Part 3, in the page's style and numbering (propose the smallest
     change: a new rule after G9, or a sentence in the rule where it belongs), every other sentence of the
     page that the change makes untrue, and the page's lists of answered questions and of what `rules.py`
     reads. `python3 rules.py --check` must pass in your copy; say how the count of rules changes;
   - `rules/decisions.md`: line 104 in the form of the lines before it, with the owner's two sentences above
     word for word, what the decision replaces (the complete restart of a reader at the first object of its
     sender, which cannot happen any more), and the record of the day: the question had three choices; he
     first answered "answer is A" (the first object restarts no reader, which keeps its place), then
     "stop the rule change i will reconsider" and "i dont want the rules to change so suddenly. why should
     this be an exception to the current rules that have been tested and validated already.", and then chose
     C, the form without an exception;
   - `README.md` of the folder where a line becomes untrue. Do NOT touch `overhaul/`, `background/` or
     anything outside your copy. Give the primary agent, in `words.md`, the one sentence that
     `drasi-core/lib/AGENTS.md` needs in its line about `graph_flow.qnt`.
7. **Runs.** With the change: every example instance of `graph_flow`, `graph_flow_logged`, `unit_flow` and
   `tutorial_graphs` that `check.py --list` names, every property and witness of each, buffers of one record
   and of two where an instance has a size, fixed seeds, long runs (the sustained case, not a few steps), and
   the directed cases: a reader that starts empty; a reader that loads from its inputs (confirm that it could
   never begin before its senders serve); a reader with a bootstrap provider that is ready before the sender's
   first object; a component that is removed and added again; a sender whose object goes and comes back while
   its reader works; in the logged graph a crash between the first object and its store, and a crash while a
   reader waits. Does a reader ever miss a record or take one twice?

## Rules

- Weaken no property, shrink no instance, change no expectation to make a run pass (spec/AGENTS.md,
  Integrity). A property that breaks is the finding: give the shortest trace in the words of the running
  example (`orders`, `audit`, `left`, `right`, `joined`, `big-orders`, `email`, `disk`).
- Change nothing that this decision does not need. If you see another fault, write it in `words.md` under
  "Seen, not changed".
- Report only results that you produced: the command and the simulator's summary. The simulator is no proof;
  say so where it matters. A run that cannot finish (memory, time) is reported, not hidden.
- If the rule cannot be stated without a second decision of the owner, stop there and say which.

## What you hand back

In `.overhaul/scratch/mc1/`:
- `c-final.patch`: `diff -ruN spec-before spec` (it must apply to `drasi-core/lib/spec` with `patch -p1`);
- `words.md`: each changed rule sentence before and after; each changed property or definition with its
  reason; the new instances, invariants, witnesses and broken-rule tests by name; the exact commands
  (`python3 lib/spec/check.py --filter …`, `mutants.py …`, `rules.py --check`, `pictures.py --check`) that the
  primary agent must run with the model checker, and the lines of `check.py --list` that are new or changed;
  "Seen, not changed"; what you could not confirm;
- `runs.md`: the table of your runs (instance, seeds, runs, steps, result).

Final message, at most 25 lines: the rule as you wrote it; what holds and what broke, with counts; the case in
which the two forms of "has an object" differ; how the count of rules and checks changes; what you could not
confirm; anything that needs the owner.

Budget: 120 minutes. If you are not done then, hand back what is proven and say what is left.
