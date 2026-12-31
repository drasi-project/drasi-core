# Two questions for the owner: run each choice on scratch copies of the models first

You change NOTHING in a repository. Copy what you need from
`<work>/drasi-core/lib/spec` (read only) into your folder
`<work>/.overhaul/scratch/model-picks/` and work only there.
The simulator only (`quint run`, fixed seeds, one run at a time); never `check.py`, never TLC (another engineer
builds on this machine). Read first: `lib/spec/AGENTS.md` (integrity rules), `lib/spec/README.md`,
`lib/spec/rules/computation-graph.md` (B1 to B7, S3, G4 to G9, A6, A12), and the models `mcg.qnt`,
`graph_flow.qnt`, `graph_flow_logged.qnt`, `unit_flow.qnt` with their example graphs, and how `check.py` names
the instances and the properties of each.

The owner decides both questions. He wants each choice run on a model before a pick: the sustained case (long
runs, not a few steps), a buffer of two records as well as one, and every model that the choice touches. Your
work is the evidence, not the decision.

## Question 1: a stop while a component drains

Today the action `command` of `graph_flow.qnt` and of `graph_flow_logged.qnt` refuses a user's stop of the
switch while the component drains (the drain has taken the component out of `g.on`, and the guard asks for it).
`mcg.qnt` allows it (`canCommand`: a stop when the flow is not "Off"). The owner's rule: start and stop can be
called at any time.

- **Choice A**: the joined models accept the stop. The drain ends at once, as an abort: what the component
  read and did not process is given back, and the flow is Off.
- **Choice B**: as today.

Build A in scratch copies of both joined models. For every instance of both: do all properties hold? Is the new
step reached (count it)? Read each property whose words are about a drain or about the switch
(`stopReturnsOnlyAfterTheDrain`, `noDrainIsStuck`, `theSwitchIsTheUsers`, `aDrainTakesOnlyWhatWaitedWhenItWasAsked`,
`aDrainProcessesAllThatWasLoggedBeforeItWasAsked`, the properties of `unit_flow`, and others you find): does it
still say what its comment says when a user can cut a drain, or does it now hold for an empty reason? Also: a
`stop` of the COMPONENT (the state Stopping) that drains, and then the user's stop of the switch: what does the
state do, and does `stop` return?

## Question 2: the first object of a sender, and a reader that began before it

In `graph_flow.qnt` every new object of a component begins "again" (`follow`: `o == "new"` gives `begunAgain`),
the first object too: the epoch goes from 0 to 1, and each reader that has a place on it loses the place and
restarts completely. A reader with `bootstrap: none` can begin before its sender has an object. So when
`left` is built for the first time, `joined` (reads `left` and `right`, `bootstrap: none`, already running on
`right`) restarts completely and throws away what it has from `right`. With two such readers of one sender the
property `oneChangeDisturbsOnlyWhatReadsIt` breaks with no request at all (an engineer found it with random
scripts on the Rust core, and the simulator shows it on a scratch graph: two readers of one source,
`NO_BOOTSTRAP = {1, 2}`, seed 0x44662; his files are in
`<scratch>`). No example graph of the model has this.

- **Choice A**: the first object of a component does not begin "again". Its output begins; no reader loses
  its place for it. Only a later new object (after the first is gone, or a component that is added again)
  begins again as today.
- **Choice B**: the behaviour stays, and the property does not count a beginning that follows the first object
  of a sender.

Build both in scratch copies (`graph_flow.qnt`, and `graph_flow_logged.qnt`, where the count of builds `born`
exists already; `unit_flow.qnt` if it is touched). First show the fault as it is today on a graph of yours
(two readers of one source without bootstrap; and `left`, `right`, `joined`). Then for each choice, on every
example instance and on those graphs: do all properties hold? For A say exactly what tells a first object from
a later one in the model, and check these cases by a directed run each: a reader without bootstrap, a reader
that loads from its inputs (it cannot begin before its senders serve: confirm), a reader with a bootstrap
provider that loaded before the sender's first object, a component that is removed and added again (LG3), a
crash in the logged graph between the first object and its store. Does a reader ever miss a record or take one
twice (`aReaderGetsEachRecordOnceAndInOrder`)? If you see a third choice that is simpler than both, describe it
in two lines and run it too.

## Rules

- Fixed seeds; say the number of runs and steps for each instance; a run that the simulator cannot finish (out
  of memory) is reported, not hidden. Use both buffer sizes 1 and 2 where the instance has a size.
- Weaken no property to make a choice pass. A property that breaks under a choice is the finding: give the
  shortest trace in the words of the running example (`orders`, `big-orders`, `email`, `left`, `right`, `joined`).
- Keep for each choice the difference from the unchanged model as a patch file in your folder
  (`q1-a.patch`, `q2-a.patch`, `q2-b.patch`), so that the choice can be applied after the owner's answer.

## Report (final message, at most 25 lines)

For each question and each choice: the properties that hold and break, with the counts of runs; whether the new
step was reached; what a user sees in the running example; the price of the choice in one line. What you could
not confirm (the simulator is no proof). No recommendation is needed, but say it if one choice breaks nothing
and the other does.

Budget: 100 minutes.
