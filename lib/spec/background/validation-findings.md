# What the validation of the models found

*Claude wrote this page for the owner of the design: "I" is Claude and "you" is the owner.*

Written on 2026-12-28, last changed on 2026-12-29. This page lists what the tests of the models found: the questions that only you could answer, with your answers, the faults in my own models that I fixed, and the small things. The runs and their results are in [tutorial-stories.md](tutorial-stories.md) ("The runs"). The second author's full report is in [scratch-results/second-author-report.md](scratch-results/second-author-report.md).

You answered the nine questions of this page on 2026-12-29. Your words are lines 92 to 100 of the register ([decisions.md](../rules/decisions.md)). The rules page, the page of the unit rules and the models have the answers since the same day. All ten models are accepted (line 99). No code was changed.

## Your answers to the nine questions (2026-12-29)

| | The question | Your answer | Where it is now |
|---|---|---|---|
| 1 | The graph builds `big-orders` while DrasiLib still prepares an all-or-nothing change. Which settings does it get? | The settings from before the change. The preparation is isolated from the running graph. | Line 92. Rule 58 of the unit rules. Both models of DrasiLib as a unit changed. |
| 2 | Is a graph with one query in memory and the others on disk gone from the design? | Yes. One choice for the whole graph. | Line 93. Rule M1, unchanged. Step 8b of the tutorial changes. I did not edit the tutorial. |
| 3 | An all-or-nothing change adds `big-orders`, and `orders` is not in the graph. Has the change ended? | Yes, as applied. `big-orders` is Blocked and waits. | Line 94. Rule 59 of the unit rules. The model said so already, and now has an example for it. |
| 4 | Is a damaged object dropped at a switch? | No. It is kept. After a put-back it comes back, and the component is Failed as before. | Line 95. Rule 60 of the unit rules. The model of a host's change changed. |
| 5 | After a put-back, does a component have its data back? | The component is asked what the change loses. If it answers that it can keep its data, it keeps its data. | Line 96. Rule G6, and rule 61 of the unit rules. The join of a host's change with the flow changed. |
| 6 | Do the numbers of a query go on after it is built again? | A new epoch, and the numbers begin again. After a stop and a start the numbers continue. | Line 97. Rule G6. |
| 7 | Is a record lost when its sender is removed while its reader waits? | Yes. | Line 98. Rule G5. |
| 8 | Do you accept the five models that were not accepted? | Yes. | Line 99. |
| 9 | Does one start request end the error of a reader that lost its place while it was stopped? | No. The reader is Failed first, and a second start request ends the error. | Line 100. Rule G9, new on the rules page. |

What follows from the answers, and is in the models now:

- Answer 4 gives the states one change that the table of the state model does not have: from Stopped or Blocked to Failed, when a damaged object comes back at a put-back. I added it in the model of a host's change only. The state model itself is unchanged.
- Answers 5 and 6 together, as I read them: a component that keeps its data goes on like after a stop and a start. Its epoch, its numbers and its positions stay, and no reader loses its place. Any other component begins again. A switch back follows the same answer.
- Answer 5 with your rule for a slow reader: a component that keeps its data can lose its place while it is stopped for its switch. Its new object is then Failed for the error. In an all-or-nothing change that puts the change back, and the component is Failed with its old object too. A component that begins again has no such error, because it loads everything again.
- Answer 1: DrasiLib begins to apply a change only when no build of a component of the change is in progress. A component that still has no object then is built with the settings of the change.

What ran after the models took the answers: every check of every model passes, in one run (1,344 checks, 70 minutes). Each broken-rule test of the five models whose text changed is noticed (131 tests), and so is each test of three more models that have tests checked through a changed model (113 tests). The rules page agrees with the models. The lines are in [tutorial-stories.md](tutorial-stories.md) ("The runs"). Not run again: the 67 broken-rule tests of the two models that nothing of the change reaches (the flow in memory, and what a component waits for), and the long random runs on the large tutorial graphs. Those graphs are of the join of the states with the flow in memory, and only comments changed in that model.

## The rules for slow readers, and what the scratch runs showed

You decided these rules on 2026-12-29 (lines 82 to 90 of the register), and they are on the rules page: S3, S4, S5, S7 to S9 and B5. The models have them since the same day.

What the runs showed about the three rules with larger buffers, which corrects what I told you before them: "no record is late" holds for a join that two sources feed. In the diamond it held only because every buffer had one record, so the slower of `big-orders` and `rush-orders` was in error before its record could come late. With a larger buffer the slower one stays, and its record can come late at `all-orders`. The same happens when a sender waits. The runs are in [scratch-results/slow-reader-new-rule-2026-12-29.md](scratch-results/slow-reader-new-rule-2026-12-29.md), last section.

What ran after that change, on 2026-12-29 before your nine answers: every check of every model passed (1,313 checks, counted after rule L6 went in), each of the 126 broken-rule tests of the six models that the change touched is noticed, and the rules page agrees with the models. The 177 tests of the four models that did not change ran in the morning and were not run again. The lines are in [tutorial-stories.md](tutorial-stories.md) ("The runs"). The long random runs on the large tutorial graphs passed too: 15 of 15 lines, in one run of 45 minutes.

The finding in the logged graph, and your answer. `orders` had a buffer of one record, `email` was a reaction, and `disk` was two steps behind. `orders` pushed two records before `disk` had the first. The first record went, and `email` was in error for a record that it was never offered. You decided on 2026-12-29 (line 91 of the register, rule L6): a push or a reduce that would drop a record that `disk` does not have waits for `disk`, and the wait follows the size of the buffer. The model of the logged graph and its join with the states have the rule. Three forms were run on a scratch model before your answer: no wait, this wait, and a sender that takes no step until `disk` has its last one. The runs are in [scratch-results/slow-reader-model-change-2026-12-29.md](scratch-results/slow-reader-model-change-2026-12-29.md).

What the models cannot show: they have no speeds. A reader is called slow there by its position: it processes, and it has not processed the oldest record of a full buffer.

## Faults in my own models that the tests found, and that I fixed

1. The join with the logged graph had a check of mine that was too strong. A stopped reader whose sender goes on past its buffer starts again completely when it is started. That is your rule for a full buffer, and the check now says so.
2. DrasiLib as a unit: when a part left during an open change that removed a component, the object of that component stayed. After a put-back it ran without its part. It is now disposed with the others.
3. A host's change: a component that was Failed before the change, and that the graph then built anew with the new settings, could fail again without putting the change back. It now puts the change back (rule 55, first sentence).
4. A host's change: a damaged object was kept and started again after a put-back. I first made the switch drop it. By your answer 4 it is kept, and it comes back as an object that is never started again.
5. The cycle search of the topology model followed at most five connections. A ring of six or more components was accepted. The search now follows as many connections as the graph has components. No example of the model was large enough to show this before.
6. The whole-run checks of the state model did not end on its two examples with three components. They now run on a smaller example with three components, one request and one failure.
7. The join of a host's change with the flow had a check of mine that was too strong. An all-or-nothing change stops `big-orders` for its switch. The time limit passes first, so the change is put back and `big-orders` starts again on its same object. Meanwhile `orders` pushed it off a full buffer, so it starts again completely. That is your rule for a full buffer. The check said that only a new object begins again, and it now allows this case.
8. A host's change: the limit that I set on requests in an example also counted the stops that DrasiLib makes by itself for a switch. When the limit was used up, a change could not end, and the checks that things finish failed. That was a fault of my limit and not of the design. The requests of a host now have a limit of their own, and a check on every example says that the limit never holds DrasiLib back.
9. A host's change: I had written "without its time limit a change can stay open" as something the model must be able to show. The checker shows the opposite on all seven examples: every change ends without the time limit. It is now a check that holds. (This fits answer A of question 4. With answer B it would not hold.)
10. DrasiLib as a unit: my two checks that things finish had never been through the checker in full, and four of them failed. Both faults were in the checks.
    - "Every change ends" said that a change ends even when its time limit never passes. That is wrong for a change that waits for a missing part: your rule is that such a change stays open until the part arrives, the time limit passes or the host withdraws it. The check now says: every change ends, at the latest when its time limit passes. The model also shows the other side: without the time limit a change can stay open, when the part leaves again each time that it arrived.
    - "The instance settles" treated all the steps that DrasiLib takes by itself as one. So a run counted in which DrasiLib started `big-orders` again and again and never carried out a removal that was due. Each step now counts for itself.
    - The same check failed for a host that stops and starts the instance for ever: each time, DrasiLib starts the components again before it disposes an old object that it kept, and the host stops the instance before DrasiLib gets to it. The check now says: the instance settles when the host has ceased to stop and start the instance, and the missing part has ceased to come and go. I think this is the right promise. If you want the stronger one (the status comes to Settled also while a host stops and starts the instance without end), DrasiLib must dispose a kept object before it starts the component again.
    Three broken-rule tests now show that these checks see a DrasiLib that never carries out a removal, never disposes a kept object, or has a time limit that never puts a change back.

## Examples that I made smaller so that the checks end

Each of these is an example of mine. No rule and no check changed. Where an example lost something, the line says what.

1. The join of the states with the flow, the chain with a stop: one example had 24.7 million states and took 16 minutes. It is now two examples: the chain where the user stops and starts and nothing fails, and the chain where a component fails and the user asks for nothing. A stop and a failure in one run is no longer tried on the chain; a new example tries it on two components.
2. The same join, the diamond: its whole-run checks took nine minutes in one run. They now run in one example for each kind of request (a stop or a start, a removal, a new object). The diamond allows one request, so these together have the same runs. The example with a removal is there twice, because its three checks in one run took 14 of the 15 minutes that the runner allows when four runs go at once. Nothing is lost.
3. The join of a host's change with the flow, the two-component example: it now has room for every stop that DrasiLib can need (four; it had two). With that room, two changes of `orders`, the time limit and a failure in one example took eight minutes for the rules alone. So the example with two changes of `orders` now has the time limit and no failure. A failure is tried with one change of `orders`, in two examples: one with a failure only, and one with a failure and the time limit. Lost: a failure together with a second change of `orders` (random runs only). The whole-run checks run on the two examples with one change of `orders` and one cause each (the time limit; a failure). With both causes in one example they passed once (5 of 5, 7 min 55 s); that run is too long to keep.
4. The same join, the chain of three: the time limit does not pass there now, and nothing fails. A put-back is tried on two components. Its whole-run checks (every stop returns, every change ends, the graph comes to rest) passed once by hand (3 of 3, 19 minutes); they are too long to keep in the set.
5. The tutorial graph of Getting Started, step 4: the checker tries it with one change of the source. With two changes it passed once in full (6.2 million states, nine minutes), and it now has random runs.
6. DrasiLib as a unit, the example with a store on disk: its whole-run checks took ten minutes with three definitions. They now run on a copy of the example with two definitions (46 seconds). The checks of one state still run with three.
7. The random runs on three large tutorial graphs: I had declared more runs than the runner can make in the hour that it allows for one line (Building Comfort 15,000, Curbside Pickup 15,000, the OTel graph 10,000). With a fixed seed the simulator uses one thread, which is two to five runs in a second on these graphs. Building Comfort ended at 51 minutes; the other two did not end, and found no broken rule in their hour. The counts are now 10,000, 5,000 and 3,000.

## What the broken-rule tests found

For each rule I changed the model so that it breaks the rule, and asked whether a check notices. In the six models that had no such tests, 39 changes were not noticed by any check. All 39 now have a check, and five more that came up on the way. Two of them needed a different sort of test:

- A stop request that does not record "not to run": no check can fail, because the changed model does nothing that the model cannot do. A witness is lost instead, and the test looks for that.
- A start request that does not reset the retry count: only a whole-run check can see it.

The three joins had their lists of such tests, but the lists had never run. At the first run, 7 of 20 broken rules were not noticed. All are closed now:

- In all three joins, nothing checked that `stop` returns only after the drain is over. A model in which `stop` returned in the middle of a drain passed every check. Each join now has a check for it. (Three of the seven.)
- The join with the logged graph: nothing checked that, after a crash, a component whose beginning `disk` did not have begins again. It now has a check.
- The join with the memory graph: the check "one change disturbs only what reads the changed component" accepted a component beside the changed one, when both read the same sender (`rush-orders` beside `big-orders`, both under `orders`). The check is stricter now: of the components that begin again one is first, and every other one reads it.
- The same join: my test "a drain never ends" asked a check of one state. Only a check of whole runs can see it ("every stop returns"), and the test asks that one now. A new test shows what the check of one state is for: a flow that does not follow a stop.
- The join of a host's change with the flow: the test "the flow of a failed component stays on" ran on the example from which I took the failure out today. It runs on the example with a failure now.

I also added five tests for the checks that things finish in the two models of DrasiLib as a unit (a removal that is never carried out, a kept object that is never disposed, a time limit that never puts a change back, a change that is never ended, a stop for a switch that is never made). All five are noticed.

After the models took the rules for slow readers (2026-12-29), the tests of the five changed models ran again. The tests of a sender that waits went with that rule, and each new rule has tests of its own. Seven tests did not come out as expected at first. No rule was wrong, and all seven are closed:

- Three tests no longer reached their case. Their examples had relied on a sender that waits at a full buffer, and no sender does that now. Two of them run on another example of the same model. For the third, the one command in an example of the logged graph can now go to `email` too, so that a drain behind a sender that has ceased is reached again.
- Three new tests of mine made the checker stop with an error and failed no check: the changed model left a reader at a record that its buffer no longer had. I wrote them again so that a check fails.
- One new test of the join with the logged graph changed nothing that a check could see. It now puts the end of an error into memory only, and the check of the line of writes fails. That join had no example in which a start request ends an error; it has one now.

The checks themselves found one fault of mine in the same change. A new check in the join with the memory graph was too strong. It said that no component begins again without a request of the user. A reader rightly begins again when its sender gets its first object. The check now says what the rule says: an error ends with a start only after a request of the user.

## Words on the rules page that do not match the accepted models

These are corrections of words, not of rules. I have not made them. Say yes and I make them.

- P8 says that the graph retries a failure. The model retries only a failure that can pass. A failure that cannot pass waits for a request at once.
- W2 and W3 say that a component that waits is Pending or Blocked. A component whose creation failed is CreationFailed, also when it would have to wait.
- D3 says that a finding changes only with a part that it names. The finding "the scope does not provide this" names no part, and it changes when an identity provider or a secret store is added.
- G1 says that data flows only through a Running component. During a stop with a drain the component is Stopping and still processes what was waiting. G4 says so, and you accepted G4 with its model on 2026-12-29. So G1 needs "or while it drains".

## Smaller things that follow from the rules

The first three are the second author's, from runs that it wrote. I have read them and not repeated them.

- The user's switch has no effect while a stop drains.
- A pause at a full buffer can cost the paused reader its place, and then a complete restart.
- After a crash of a logged graph, `email` can get the same record a second time, with the same id. The page does not say so.
- In a logged graph too, a stopped reader that falls behind its sender's buffer starts again completely.
- A stop of the instance leaves a Failed component Failed (known defect 21). The models allow it.
- The checks that things finish assume that every hook returns. A hook that hangs is outside the models (known defect 8).

## What the models still do not cover

- A steady stream of changes. Every model has a fixed number of changes, so no model can say how often a reader that stays slow falls off a buffer.
- A bootstrap provider that is absent, fails or never ends.
- A change of a host while data flows in a graph that logs its data.
- A change of connections, and the user's switch, in the join of a host's change with the flow.
- A crash during a shutdown or during the release of a resource.
- Lengths of time.
