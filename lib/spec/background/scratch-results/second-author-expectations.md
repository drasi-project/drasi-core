# Expectations of the second author (written from the two rules pages only; no model opened)

R = `../../rules/computation-graph.md`, U = `../../rules/drasilib-as-a-unit.md`. "must" = the page requires it.

## A. Plumbing
1. P1/P11/W2. `disk` is absent, `big-orders` is bound to it: `big-orders` is Pending, no object, no hook; when `disk` appears it is built.
2. P4/G2. `orders` fails, or the user stops it, while `big-orders` is Running: no state change and no hook on `big-orders`.
3. P4. `big-orders` can be Running while `orders` is still Creating / Stopped / Failed / CreationFailed (reachable, not only allowed).
4. P5. `orders` is removed while `big-orders` is Running: `big-orders` goes Stopping (with drain), then Blocked, never straight to Blocked and never stays Running at settle. When `orders` is added again, `big-orders` becomes Running without any request.
5. P6. `disk` is removed: every object built with it is disposed first; `big-orders` ends Pending; `disk` is not released while any such object exists.
6. P6. The clean-up of `big-orders` fails for good: `disk` is still held and another user of `disk` waits; what needs fixing names `big-orders`.
7. P4/P6. Removing `orders` never waits for `big-orders` to stop, unless a resource is shared. (Page: P6 is the one way.)
8. P7. The connection orders->big-orders does not fit: `big-orders` Blocked, `orders` Running.
9. P3. `big-orders` fails while Running: next state is Failed, with no Quiescing/Stopping drain; the damaged object is never started again (a new object must be created).
10. P3. No component leaves the graph from another state than Disposing, also one that was never built.
11. P8. After N automatic retries of a creation the graph takes no further step for it and settles.
12. P9. Start for a Blocked component: no hook, remembered; when unblocked it runs. Stop for a Blocked component: when unblocked it stays Stopped. After CreationFailed: start and stop refused, create-again accepted.
13. P10. Saved state of `big-orders` survives stop, fail, replacement, shutdown; only removal erases it, and removal does erase it.
14. P11/U57. An all-or-nothing change adds `rush-orders` whose subscriber `all-orders` is in the graph: until applied, `rush-orders` is Pending with no graph step, and `all-orders` stays Blocked.
15. P12/P13. When settled, every component that is to run and does not run has a cause; the named request is valid; a Running component has no cause; settled + nothing to fix => all wanted are Running.
16. P14. After shutdown no object, except of a component whose clean-up waits for a request.
17. P5+P4. A component is added while its producer is Failed: it is built and becomes Running.

## B. Definitions
18. T1/K6. A connection that closes a cycle is refused, graph unchanged. Any accepted sequence of changes leaves the graph without a cycle.
19. T1/T2. `big-orders` naming an absent `orders` is accepted with a finding "cannot start"; bound to absent `disk`: accepted with "cannot be built".
20. T3. Removal of any part in any situation is accepted.
21. T4/D3. A finding changes only with its own component or a part it names. `orders` changed so its port has another kind: `big-orders` gets a finding, in the same change.
22. V1. Validate answer = apply answer (accepted, faults, findings made and cleared).
23. D1. A component without a finding has everything.
24. K3. A source with an IN connection and a subscriber of a reaction are impossible.
25. W2/W3/W4. finding holds build <=> Pending for want of a part; finding holds start <=> Blocked; when settled both lists name the same problem.

## C. Flow, memory graph
26. C2/A2. A record stays in the buffer of `orders` until both `big-orders` and `audit` have processed it (while both are processing), also when the join has read it.
27. C5. For each sender the order of its records is kept in the inside buffer and in processing.
28. C5. A late record is delivered and counted, never dropped.
29. C6. One record in gives at most one record on each OUT port; output, state and position change together.
30. S1. `orders` stops while 2 records wait for `big-orders`: `big-orders` processes exactly the records with Graph Time before the stop, from all inputs, then waits with an empty inside buffer; then `email` does the same with `big-orders`' records.
31. S1/A1, two senders. `left` stops at time t; `joined` processes records of `right` logged before t, does not process records of `right` logged after t while it waits, and processes these after `left` works again, none twice or lost.
32. S2. `joined` with `left` and `right` both ceased: only `left` comes back: `joined` still waits.
33. S3. Full buffer with `audit` slow and processing: `orders` waits, nothing is lost.
34. S3. Full buffer with `audit` stopped: `orders` goes on, the oldest leaves, `audit` lost its place; when `audit` starts it restarts completely, and is afterwards correct.
35. S3/A4. `big-orders` waits at its full buffer because `email` is slow: `orders` waits, `big-orders` never loses its place.
36. S5. `big-orders` fails or is stopped and comes back with its place kept: goes on from its position, no record skipped, none processed twice.
37. B2/B4. `big-orders` starts with 3 records in the past of `orders`: loads the state, then takes exactly the records after the position; nothing twice, nothing missed.
38. B5. `orders` waits at the full buffer for a loading `big-orders`; a loading reader never loses its place.
39. B6/B7. `big-orders` restarts completely: `email` restarts completely too, and its readers; diamonds: `all-orders` too; `rush-orders` does not.
40. A7. `orders` failed, or switched off, or lost its place: no reader gets its state; a waiting sender still gives it.
41. A8. `orders` stops during the load of `big-orders`: load given up, begun again when `orders` works again. When only a sender that waits: load goes on.
42. A9. With B1 `audit` never gets records pushed before it was ready.
43. F1/F2. Switch off => no record processed. Drain: exactly the records logged before the request; then off.
44. A12. `orders` ceases in the middle of a drain of `big-orders`: drain ends with the records it may process (before the earlier of the two times); switch off; not waiting.
45. A12. Start during a drain: drain ended, component goes on, nothing lost or twice.
46. M1/A13. Process restart: every buffer empty, every component starts by its way, switch kept; a drain was running => switch off.
47. General correctness: when everything has processed everything, state of each B2 component equals what its senders' states imply (no gap, no duplicate) whatever failures came between.

## D. Logged graph
48. L2. `disk` is never more than N steps behind; at N=0 no difference at any moment.
49. L3. No "accepted" for a change that a crash can still lose; no record in `email` that a crash can still lose.
50. L4. After a crash the graph equals an earlier moment of the whole graph: the position of a reader is never ahead of its sender's sequence.
51. A16. After a crash a record made again has the id of the lost one, no new epoch; `email` never gets two different records with one id... and never sees an id again that it already processed.
52. A15. `email` does not load the state of `big-orders` while a step of `big-orders` is not on `disk`.
53. A14. A user stop that is on `disk` survives the crash; one that is not is undone together with everything later.
54. Finishes: `disk` always catches up; every pushed change is in the end accepted; in the end `email` has everything.

## E. Both together
55. G1/S6. `orders` in any state but Running: `big-orders` gets nothing logged after the ceasing, stays Running, waits.
56. G4. Normal stop of `big-orders` with 2 waiting records: they are processed in Stopping/Quiescing; records pushed after the request are not; then Stopped. After a failure none are processed. Switch unchanged (G3).
57. G4+S3. During the stop drain of `big-orders`, its reader `email` slow and the buffer full: the drain waits for `email`, and ends. `email` stopped: the drain goes on, `email` loses its place.
58. G3. The user puts the switch off in Pending; the component becomes Running and does not process. Drain asked in a component that is not Running: switch off (nothing to finish).
59. G5. `orders` removed: `big-orders` finishes records logged before it ceased, then Blocked. The buffer survives the disposal of `orders`.
60. G6. `big-orders` is failed, new object created: complete restart, new epoch, `email` restarts completely.
61. P5+A8. `orders` removed while `big-orders` loads: the load is given up, `big-orders` stops and ends Blocked; no hang. `orders` added again: loads again.
62. B6+failure. `big-orders` fails in the middle of a complete restart: no half state is kept as if it were complete; after recovery it starts again and is correct; readers too.
63. P6+flow. `disk` goes away while data flows: `big-orders` stops (drain), is disposed, Pending; its readers stay Running and wait; `orders` does not wait for it; when `disk` returns, it is correct again.
64. S3+user stop. Full buffer of `orders`, reader `big-orders` is being stopped (not finished): `orders` goes on or waits, but never for ever.
65. U54+G6. All-or-nothing replaces `big-orders` and is put back while data flows: the old object is started again, one object started at a time, and the result is correct (no record lost or twice).
66. G7. When nothing more can happen, each component has processed all or a named component at or before it does not process.
67. G8. With a cycle: Running components that wait for ever with nothing to fix (reachable), which is why K6 exists.
68. S1 through a chain: `orders` ceases, `big-orders` waits, then `email` waits; `orders` returns: all go on without user.

## F. It finishes (user makes no further request; failures are not owed)
69. Every stop returns: Stopping leads to Stopped/Blocked/Failed or another state. Under G4 also with a full buffer and a slow reader.
70. Every drain ends.
71. Every S1 wait ends once all senders process again.
72. Every loading ends or is given up, if senders are available.
73. The graph always settles (P12), also after failures up to the retry number.
74. A removal ends: the node leaves the graph, unless clean-up waits for a person.
75. A shutdown ends.
76. After the last failure/request, a graph in which nothing needs fixing and all switches are on processes every record.
77. An all-or-nothing change always ends (applied or put back) within its limit; best effort ends.

## G. DrasiLib as a unit
78. U7/U9/U11. A refused definition: no revision, nothing stored. A no-difference definition: no new revision. Accepted: one revision, one journal entry.
79. U20/U22/U33. A failed bundle: previous configuration back as a NEW revision whose entry names the one it reverses. A wait does not put it back; the limit does.
80. U34. No data erased before every other step succeeded; after the first removal, never put back.
81. U53. Another definition during an open all-or-nothing change is refused; a withdrawal accepted.
82. U35/36/39/40. Never two started objects of one component; a staged object never holds the data; the state is that of the active object.
83. U54. In all-or-nothing the replaced object lives until the change ends; put back => same object.
84. U55. A component Failed before the change does not fail it. An old object whose stop keeps failing does.
85. U50. Best effort, staged object cannot be built: the active object keeps running with old settings, component is on the fix list, configuration stays accepted.
86. U17. An update refused by a running object: Failed, with cause, not started again; a new definition can still come.
87. U56. New process: unfinished all-or-nothing is put back if removals had not begun, else finished; best effort is finished.
88. U57. The node of an added component is Pending until applied; removed if put back.
89. U47/48/49. A supplied object: from there nothing written to disk; new process starts from the last kept revision; keeping never starts again.
90. U24/25. A snapshot is unchangeable, re-applying is a new revision.
91. U2. A shut-down instance does not start again.
92. U6. Start/stop/retry: no revision.
93. P4+U15. A subscriber may be built/run before its producer.

## H. Contradictions, silences, undefined terms on the pages

Contradictions
C-1. S5 against G6 + P3. S5: a failed component keeps state and position and goes on. P3: an object damaged by a failure is never started again, so there is a new object. G6: a new object restarts completely. So after a failure of a started component S5 can (almost) never happen; the pages do not say when a failed component's object is not "damaged".
C-2. P10/U42 against G6/B6. Saved state is kept through replacement and failure; a new object throws away all its state. What is the saved state then for?
C-3. S1 "waits" against S3/A4. S1 applies when a component "waits"; S3 says a component "waits" at a full buffer; S6 says "waits because of the rules of the data flow". Literally the readers of a sender that is held at a full buffer would be told it ceased, and would wait; A4 says such a component still counts as processing (as a reader). Its place as a sender is not said.
C-4. S6 lists two cases (not Running; waits by flow rules); a Running component with its switch off is neither, but G1 includes it.
C-5. F2 "then the switch is off" + G4 "drains as under F2" against G3 "a stop leaves the switch as the user set it".
C-6. P6 "the one way in which a subscriber can hold back its producer" against S3/A4 (full buffer).
C-7. T1 "only for a fault that this entry decides" / U8 "own entries decide" against "a connection that closes a cycle", which other entries decide too.
C-8. U15 (order needed) against P4/G2 (R section 11 says no order is needed, U is not corrected).
C-9. U14 (a component after it is *rebuilt*) against P4 (nothing in a producer's life changes its subscribers' state) and B7 (it restarts in the flow only).
C-10. P9 "after a failed creation neither start nor stop is valid" against G3 "a command sets the switch in any state" - unless start/stop mean two different things (see T-1).
C-11. M1 "logs none of the data" against S1, F2, A11, G5 "records logged before" in the memory graph.
C-12. P1/P3 know one object per component; U35 has two. R does not mention the staged object at all.

Silences
Q-1. A record pushed at exactly the Graph Time of the ceasing: before or not?
Q-2. S1: "every available record" - from the ceased sender only, or from all inputs?
Q-3. Does a sender wait at a full buffer for a reader that is draining (F2) or stopping with a drain (G4)?
Q-4. What if a second sender ceases at an earlier/later time while a reader already waits or finishes for the first?
Q-5. A complete restart of a *source* (G6 with a source): does it have starting data, does its epoch change?
Q-6. A bootstrap provider (B3) that is absent, fails or never ends: which state/finding; is it a producer for P5?
Q-7. After an all-or-nothing change goes back, the old object starts again (U54): does it go on (S5) or begin again (G6)? The new object has used the data meanwhile.
Q-8. Whether user operations (start, stop, retry) are allowed during an open all-or-nothing change and how they affect it.
Q-9. Which state a component has when stop/dispose has failed more often than the retry number.
Q-10. Pause: what a paused (Quiesced) component means for its position and readers (only section 12 says no drain).
Q-11. Position of a reader whose sender was removed and added again (same name): same epoch or new?
Q-12. Whether the graph is Changing while data flows or a drain runs.
Q-13. What P5 does with a subscriber that has a second producer that still pushes.
Q-14. A crash of the logged graph and the plumbing states: L with G is said not to be modelled, but the page does not say what should happen either.
Q-15. S1 for a sender that lost its place / restarts completely: are its readers told, or do they just get the new epoch?
Q-16. A reader's switch is off while its sender restarts completely.

Undefined terms
T-1. "start" and "stop": request of P9, command of the switch in F2, hook in P2. T-2. "processing", "ceased processing". T-3. "normal operation" (S2). T-4. "available record". T-5. "damaged" (P3). T-6. "its place"/"position"/"epoch" (epoch is only used, in C9/A6). T-7. "slow" (S4), "lags" (C5). T-8. "listed" states and changes of P2/P9 - the list is not on the page. T-9. "saved state" (P10) against "state" (C6, B6). T-10. "logged". T-11. "ready" (B3, A9). T-12. "a step of its own" (P12). T-13. "finishes its work" (P5). T-14. "claim", "scope", "finding", "kind" are only half defined (K4, K5).

# Added after reading the models

Nothing above this line was changed after the models were read (sha1 2b70ac77203c2b5a760724b083d30b1088aa6a48).

- C-13. G1 ("data flows through a component only while it is Running") against G4 (a component in Stopping processes what is left).
- C-14. U54 (the change goes back: DrasiLib switches back to that same object) against P3 and U17, when a failure has damaged that object before the switch.
- C-15. U55, first sentence (a component that has the settings of the change and fails puts it back) against its second sentence (a component that was Failed before the apply does not fail it), when the component was built for the first time while the change was being prepared.
- C-16. U33/U52 (a change with a waiting component stays open, and has a time limit) against "applied": the pages do not say whether a new component that is Blocked counts as finished.
- Q-17. Several cycles of "slow reader, full buffer, complete restart": the pages do not say whether this may go on for ever.
- Q-18. After a crash the logged graph gives `email` a record that it already had, again. The pages do not say whether this is allowed.
- Q-19. A failure that is not worth a retry (the models call it "Terminal") is not on the pages; P8 says that the graph retries every failure.
- Q-20. The user puts the switch off while the stop of the component still drains.
- E-94. S3/S1: how often can a component restart completely with no failure, stop or command? (checked: x_mcg, zNo1st/2nd/3rdOwnRestart)
- E-95. U20/U23: nothing with the new settings is started before the change is applied. (checked: zNotStartedBeforeApply)
