# The evidence of the models: runs that are as long as they say, and instances for what none reaches

STEP model-evidence: every exception in a property of `lib/spec/*.qnt` is reached by an instance that the repository
checks, and a random run of the simulator is as long as its line says.

It comes after the text for the decisions 109 to 111 is committed, and changes no meaning: no step, no property and no
rule. Two readers of that text found eight losses that every rule held for, and they found them with short guided runs
of graphs that no instance had. This step closes that gap. One worker, 120 minutes.

## What was seen (the second look at that text, 2027-01-01)

- **Random runs end early.** In `unit_change` the run ends when a random definition does not fit the guards of the step:
  after 4.6 states on average in `unit_change_membership` and 11.5 in `unit_change_removal_that_waits`, and not after
  45. So "no fault in 10,000 runs" says much less there than it seems. The simulator prints "Trace length statistics",
  and `simulate.py` does not read that line.
- **Exceptions that no instance uses.** No instance has a removal together with a shutdown, and only the random runs of
  the tutorials have one together with a stop by a person. So the parts of `isExcused` for both are never tested, and
  nobody would see that one of them is too wide.
- **A wait that looks at less than it says** (read). `creationReturns` in `unit_change.qnt` asks only for removals that
  the graph knows. The other waits of H6 also ask for those that DrasiLib has still to ask for. It is only a moment.

## Tasks

1. **`simulate.py` says how long the runs were.** It reads the average length and puts it into the line of each run. A
   run whose average is under half of its steps is reported as "too short", and the program fails then, unless the line
   of the model says why the runs end (a graph that comes to rest). Measure all lines first and report the table.
2. **The runs of `unit_change` go on.** A definition that does not fit is drawn again, or only those that fit are drawn:
   take the form that keeps the number of states for the model checker the same. Say what the longer runs find.
3. **For each exception of each property** in `graph_flow`, `graph_flow_logged`, `unit_change`, `unit_flow` and
   `component_state`: the instance that reaches it, or none. Show that an exception is reached by taking it out: the
   property has to fail in that instance. Make a table in the report.
4. **An instance, or a request more in one that is there, for each that none reaches**, the smallest graph that does it.
   It must check in under 15 minutes with 3 workers, or it is a line for the simulator.
5. **The smaller graphs of the second look** that are not in the set yet: a component that reads another one twice, a
   shutdown while a removal drains, two removals one after the other without a rest.
6. Point 3 of "What was seen": look whether the wider question changes the number of states or a result. If a property
   can fail because of it, stop and report.

A property that fails for a graph that you add is a finding, and the reason for this step: give its shortest run with
`orders`, `big-orders` and `email`, and do not repair it.

## Rules

- `lib/spec/AGENTS.md`, all of it. Copy `lib/spec` to a folder of your own, and hand over one patch.
- No property, no check and no broken-rule test gets weaker. The number of checks only grows.
- The simulator runs one at a time, and the model checker with 3 workers at most. No `nice` for either.

## Done means

`rules.py --check`, `pictures.py --check`; `simulate.py` on everything that changed, with the new column; the model checker on
each new instance; the broken-rule tests of each file that changed. The report: the two tables, what was found, and which
instances the primary has to run in full.
