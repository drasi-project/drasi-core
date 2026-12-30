# Known defects of the Computation Graph code (compiled 2026-12-28 by a reader agent; head 6b888921c)

Working list for the replay against the models. "Fixed" = a commit or backlog note says so. Ids: commit hash, CW-nnn (backlog), STATE (.claude-session-backup/STATE.md).

## (a) State and lifecycle
1. 5e5bef3d3 / fb3bcd316. A reader with several bootstrap inputs opened them together and held some while it waited for others; the components waited on each other and none finished loading. Fixed (inputs read one at a time).
2. 608d0539b. A database source waited at start for its reader, and the reader by default waited for the source to be running. Neither started. Fixed.
3. DP1 report. Producers started before readers: a re-readable source waited in its own start until every reader had recovered; readers were not started until the source ran. Deadlock. Never merged.
4. 91a00f62e. A source waited in its start for a reader to complete its first load. The only reader had already failed (history gone), so the start of the whole instance hung. Fixed.
5. 3345994be. A query with no bootstrap reported "bootstrap complete" when ready; its source admitted a reader without a position only if it had never bootstrapped, so a fresh set of such readers could never start. Fixed.
6. 93ba98c33. A producer in a start group was decided without being started (not created, not requested, blocked). No event, so its readers stayed undecided until a 5 s deadline; the change reported a timeout. Fixed.
7. CW-150. A source refused to start and its failure was not passed on. The reader waited the full 300 s activation limit, and the timeout was reported against the reader, not the source. Open.
8. CW-199. Whole graph told to stop while a reaction had stopped reading its full pipe. The model before it was blocked in its send, so its own input never drained, it was never paused, and the stop could not end before its deadline. Open, model only.
9. de09b4d64 / 5d436019a / CW-109. A reader was stopped or left unread while its pipe was full, and its producer stayed blocked in a send to it. A later stop or shutdown waited for that producer to quiesce, and it never did. Fixed for the direct case; 8 is the longer case.
10. component_state "differs today", DP1. A producer failed and the failure was put on its dependents: each stopped and was shown Failed though nothing was wrong with it. Even a never-started dependent went Stopped -> Failed. With another setting a reader's failure stops its producer. Open.
11. component_state "differs today". A source was removed, so the query that read it became Blocked. The view that read the query was then shown Stopped, waiting for nothing, while the needs-fixing list named it as held back. Open.
12. Gap 1. A bootstrap provider failed to build and its reader stayed Blocked for ever. The change was reported settled with nothing to fix, a retry of the reader was refused as not needed, the provider was "not in the graph". Open.
13. CW-115. A reaction's first delivery failed with a passing error and it was retrying while Running. Instance start was still reported partly failed, a second start refused as already running, a shutdown during the retry returned an error although cleanup completed. Open.
14. CW-169. A change added a reader of a running producer and restarted that producer in the same request. The producer started again before the new connection was bound. Open, model only.
15. CW-200. A stop cancelled a component while it was initializing. Published creation-failed, but its object was not disposed as a failed initialization; a later removal or shutdown disposed it for another reason. Open, model only.
16. CW-198 item 1. A restart was requested while the component was still starting or stopping. After a 10 s wait nothing matched, and the restart was recorded as done though it never happened. Open.
17. 5049a017c, CW-198 item 2. A restart or replace was planned while the component (or follow-up work of the same change) was still moving. The state moved on before the step ran, and the step was refused as stale. Fixed for own start; open for other follow-up work.
18. CW-198 item 3. Several one-time instructions ran in one pass and a later one failed. The earlier ones were not recorded as done, so the retry ran them again (a second restart). Open.
19. CW-190 item 2. A reaction reported a permanent failure without the delivery class. The graph treated it as passing and retried the same change for ever. Open.
20. CW-190 item 5. A bootstrap provider failed with a passing error, but only its text reached the reader. The reader was failed permanently instead of retried. Open.
21. db115d6bd. A query's bootstrap failed, then all queries were told to stop. The sweep skipped it and it stayed in the error state. Fixed.
22. 70960b957. An instance stop met a component whose stop failed, so the remaining components were not all attempted and the stop could not be retried. After a reconciliation error, paused producers could stay paused. Fixed.
23. CW-107. A very large graph (4,096 components) stopped everything at once under a per-component 5 s limit; components that stop quickly alone missed the limit and were reported failed. Open.

## (b) Flow of changes
24. STATE forward_emissions. A producer sends to its readers one after another and waits for each. One slow reader with a full pipe holds the producer and every reader after it. Open.
25. DP1, fan-in. A reader of two producers was Blocked because one was absent, while its connection to the running one was on. That pipe filled, the running producer stopped after 3 changes, and its other, healthy reader got only those 3. Open.
26. STATE shared inbox. Several inputs of one query share one bounded queue. One busy source can fill it and hold the other source's sends. Open.
27. STATE, 8503ab3ad / c0d99f3a3. A reader with several inputs takes whichever change is ready first, so changes from two producers can be handled out of time order. Partly fixed.
28. CW-119 item 6. A new reader is attached, or loads its first data, while the source runs. The source pauses, and its other readers wait. Open.
29. STATE hold_live. A source passing on its provider's starting data holds all its live output until the first load finishes. Every other reader of that source waits for that one load. Open.
30. CW-121. A reader with a saved position was stopped, a second reader went on, changes 4 to 8 were made. The process restarted and the record of what was skipped was gone, so the stopped reader went on from change 9 with no error. Open.
31. CW-122. A stateless relay was stopped before its first change, and changes were made meanwhile. No position to re-read from, so after its restart the query behind it never got them and no error was shown. Open.
32. CW-196. A model sent an output to a reaction, which stopped before handling it. The model stopped waiting and confirmed the output anyway, so after a process restart nothing sent it again. Open, model only.
33. 997b3f7ae (race). A producer read "this connection is off" while the connection was being switched on. It recorded the change as skipped, nobody waited for it, and it was lost. Fixed.
34. 997b3f7ae (relay). A reader behind a running relay returned and asked for a re-read. The connection into the relay dropped the re-read as repeats, so the reader never caught up and the producer's history stayed held. Fixed.
35. CW-197. A returning reader waited for a re-read, but another reader's re-read, or changes it already held, ended the wait wrongly. It failed needlessly or waited for ever while holding the producer's history. Open, model only.
36. f540d68a0. A reaction stuck on its application's full channel was stopped in mid delivery, and the change was not kept for its next start. Fixed.
37. c65de3334 / 75b2286e6. Live changes were processed while the starting data was still loading, so an update could arrive before the insert it changed; the first live changes could overlap the snapshot. Fixed.
38. b6ed17837. The starting load of a query failed, but the query was still shown as running, with incomplete data. Fixed.
39. CW-170. A reaction with tracked delivery was stopped with one delivery in flight. After the restart the outside system had the same delivery twice. Open.
40. 450e67e52, 1fe743043, CW-142. A component was restarted, moved to another store, or recreated, and numbered its outputs from the start again. The graph refused them as not increasing, so its readers got nothing more. Fixed (open for the isolated child).
41. daaa5d79d, 1f6069780. A rebuilt query with empty state kept the old query's read position and failed on its first input with a gap. Opposite case: a new reaction that should see only new results was sent old stored ones. Fixed.

## (c) Changes of a running graph and restart
42. 1cdfc61b5. A source was removed and added again while its reader was stopped. The new source's numbering was held back until the reader was rebuilt, but the plan had skipped the stopped reader, so the reader could not start and the change never settled. Fixed.
43. 651a40f43, CW-124, CW-123. A reader was replaced while its producer was sending. Its connection was off, or between old and new, for a moment, and a change sent then reached neither object. Fixed in general.
44. 9ac2a4a99, 7411067ed. A query was waiting for a missing source and was updated. The update was planned as if it could be applied now, so the update call waited for ever. Fixed.
45. 1483d6861, b84395968. A producer was to be removed while a stopped or stalled reader had unread changes. The change waited for that connection to drain, which could not happen, and timed out. Fixed, but unread changes of a stopped reader are now erased with the producer.
46. 4981c4655, CW-145. A removal "with erase" failed at the stop and was retried as "keep the data". Also a component removed before it was built had no object to erase, yet the erase was recorded as done and its old data was found later. First fixed; second open.
47. Gap 2, 0cde14568. A change was reported settled while components were still Blocked or Stopped; they ran up to 11 ms later. In another order, a failure the graph was about to retry was reported as a store failure. Open.
48. Gap 4 / CW-182. The host added its own view of a user's query. When the user later removed the query, the whole removal was refused because of a component the user cannot see. Open.
49. be88313cb. A reaction object was accepted though it named a query that did not exist, and it could not wait for one. Every later change of the graph then failed on it. Fixed.
50. CW-140. A query was rebuilt with new content, and a reaction that takes changes only simply went on. The outside system kept rows the query no longer has (no deletes sent). Open (accepted for now).
51. CW-92, CW-144. A component discarded its state because its configuration changed, with no coordinated reset of its readers. A gap or double apply is possible. Open.
52. e407c3f15. A reader built fresh in a new process, with nothing stored, held back its producer's reset for ever. A restart request also did not bring back a stopped component, or one its failure had made unusable. Fixed.

All-or-nothing and undo: no recorded defect, the feature does not exist in the code. Related gap: an update that needs a new object disposes the old one first, so a new object that cannot be built leaves the component with none.

Reader's doubts: several older fixes have only a title and were left out (6f5fa194f, acd5539dd, 9c0aee7b5, ceb2c885a, d8fd1e57d, fb11abeb1, 1a29e7ace). In 22, 37, 38, 41 the "before" is inferred from the fix. Not every one of 270 commits was read.
