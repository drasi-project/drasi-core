# Rulings on the review of the runner (review-runner-cde.md), for the repair step 5.3 R

The review read a frozen copy and reproduced nothing. So for each item: FIRST a test that shows the finding on
the live code (it must fail), THEN the fix. A finding that cannot be shown is reported as "not shown", with what
was tried, and is not fixed blind. Later slices (F, G) may have changed a place: read the live code first.

## Fix (numbers are the review's)
1. A panic while the work is dropped is not reported. `WorkEnded` (or a `Failed` that always comes) must say that
   the object is damaged, in a drop too, and the runner refuses `runs` with a damaged object. Tests: a guard that
   panics in `Drop` during `stops(Abort)`, and during a lost place.
2. A failed component stays normal in the flow until the controller calls `stops`. Rule: a failure stops the work
   in the flow AT ONCE. The runner itself makes the state change that `stops(Abort)` makes, at the moment of the
   failure, and the time at which the component ceased is that moment. The event `Failed` then tells the
   controller, which has only the hooks left to call; a `stops(Abort)` after `Failed` is accepted and changes
   nothing. This also ends the hang when the controller forgets it. Tests: `left` fails and the controller is
   slow: `joined` processes `right` only up to the time of the failure (S1); a reader that starts from a failed
   sender does not hold a load that nobody answers; `readers` never says `slow` for a reader that has failed (S4).
3. A side that outlives its component. Every call of a side (`state`, `entries`, `position`, `readers`, `size`,
   `resize`, `index`, `push`) checks the run that it belongs to and is refused after that work has ended, also
   when another component got the place, and for an old object of the same component.
4. A busy `run` starves the answer to a reader that starts (tokio's budget; the biased select). An ask for the
   present state must be answered while `run` pushes in a tight loop: a push gives up its turn when a piece of the
   component's own work waits (an ask), and the select must not always poll `run` first. Tests with the loop
   really inside the `run` of the scripted source, on a current-thread and a multi-thread runtime.
5. A poisoned lock: no object and no event. Code of the host (`StateStore::write`, `clear`, `snapshot`) never
   runs where its panic can poison the graph's lock: catch it, and it is a failure of that component with the
   store as its cause. And if the lock is poisoned all the same, every task still gives its object back with an
   event. Test: a store that panics once.
6. The exchange of an object. One clear way, in the API and in the controller's list: `built(id, keeps_data)`
   while an object is there IS the exchange (its work must have ended); `object_gone` names the object number
   that is gone and is refused for another; `built(id, true)` for a component that has no object is refused
   with an error, not ignored. Tests for both runs of the review.
8. Two `Failed` events for one stop, and a retry that ends an error. One `Failed` for one stop (with fix 2 the
   component has ceased at its first failure; a place lost after that is the flow's matter at the next start).
   And `runs` says who asks: a start request of a person, or the graph's own retry or a resume after a pause.
   Only a person's request ends an error (G9); a retry or a resume of a component that is in error in the flow
   is refused with the cause.
9. `pauses` is refused for a component that has failed or that drains.
10. A provider's stream is part of the provider's work. When the provider's work ends before the stream does, the
    load that reads it is cut and fails as a cut load does (never "complete"). A panic in the drop of the stream
    is the provider's, not the reader's.
13. Positions: within one numbering a port's pushes are all with a position or all without. The first push
    decides; the other kind is refused with a permanent error. `Present::as_of` needs a port that pushes with
    positions.
15. Wake the readers of a component at the moment it is put in error, not only at `rests`.
16. A push returns its error before the flow has the record, or the later part cannot fail. Same for `built` and
    `gone`: all or nothing.
17. The state in memory: no copy of the whole map at `entries`, at a snapshot for a reader, or at the first
    write after one, and nothing of that size under the graph's lock. Use a persistent map; look in `Cargo.lock`
    for one that the workspace already has and use that (no new download). Test with a counter of copies or of
    time: 100,000 entries, a reader starts, the next step of the sender does not copy them.
18. Starting data is not copied: the runner owns the list and gives it on as it is (C2 for starting data).
19. Ticks: no pass over the graph for each millisecond. `Flow::tick_by(n)` may be added to `graph-flow/src/flow.rs`
    as n ticks in one call, ONLY with a test that it equals n single ticks on the worlds of the replayed runs.
    This is the one permitted change in that file.
21 to 24, and section 3: the weak tests are made strong, and these get a test: the second OUT port of a push and
    of a step (C2, C6); the order of one sender over two of its OUT ports (C5); `joined` with two senders that
    both give `as_of` (B4, the position is kept for each connection); a reader that loads from a source that
    pushes in its own `run` (B5); a panic in `run`, in `present_state` and in a `Drop` (S5).
Section 4 (the controller's calls): the queue of events that the controller dropped must not lose objects without
    a word (an error from the call that would hand one back); the way to bring a component back after `leaves`
    is written down or made one call.

## Small, do if cheap (under 30 minutes each), else write the limit into the documentation
12. Graph Time follows the system clock forward (never back) with a clock that a test can set; else document
    that it is the start time plus the time that the runtime counted.
7.  One turn is a help and not a promise: say so in the documentation, with the rule of thumb for a buffer's size.
    The check and the push of two clones at once: leave.

## Not fixed, decided
11. The two models differ on a stop during a drain: with the owner.
14. A record that is passed over still counts for "late": the mark is information only; no change (the flow core
    follows the model).
20. Wakes and locks for each record, and the square cost of building a graph: measured first, in a step of its
    own with a benchmark (plan, step 5.3 P).

## Added after slices F and G (2026-12-30)
- The code changed since the review (notices, the index session, the check of a push, a changing graph: 298 tests).
  Read the live code; the review's line numbers are for the frozen copy in `.overhaul/review/runner-cde/`.
- Every repair must hold for the new parts too: a failure that stops the flow at once also during a commit of the
  index session (the piece that cannot be cut stays uncut); a damaged object after a panic in a notice step; a side
  that outlives its component also for `index`.
- The controller's list gets this line: a change of settings that changes the ports of a component (a new OUT port,
  one that goes) is a remove and an add of that component in the flow: it begins again, and so do its readers. No
  model has a port that comes or goes on a component that stays (plan, step 3.8).
- A notice due at 10:30 that is processed before order 8 of 10:29 arrives makes order 8 late (C5). That is the
  general rule and stays.
- `present_state` is answered from the state view only. A component that gives a present state keeps what it gives
  in its state (the query keeps its rows there). The runner gives no snapshot of an index. The contract says so.
