// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// The graph and its flow together: the states of `component_state.qnt` and
// the data flow of `mcg.qnt` on one graph, which changes while data flows.
//
// This model states a design, like the two models it joins. It imports both
// whole. Every step of the state of a component is an action of
// `component_state`, and every step of the data is an action of `mcg`. The
// model adds only what joins them: which state lets data flow, what a stop
// and a removal do to the data, and what a new object of a component begins
// with. It checks that the rules of both models hold together, and that a
// component that gets no data has a cause that the graph can name.
//
// The words. For the two ends of a connection `component_state` says
// producer and subscriber, and `mcg` says sender and reader. A rule here
// keeps the words of the model that it speaks of.
//
// The example: `orders` is a source and `big-orders` reads it. `email` reads
// `big-orders`. `left` and `right` are two sources that feed `joined`.
//
// What it describes:
// - G1. Who takes part in the flow (`mcg`, rules F1 and S6). Data flows
//   through a component only while it is Running and its switch is on. In
//   every other state the component has ceased processing, and the single
//   rule (S1) applies to its readers.
// - G2. A sender that does not run. A sender that is not built yet, has
//   stopped or has failed changes nothing in the state of its readers
//   (`component_state`, rule P4). A reader stays Running, no hook is
//   called on it, and it waits: under S1, or until it can begin when it has
//   no place yet (B2, G10). It goes on by itself when the sender runs again.
//   A reader can be Running before its sender is.
// - G3. The switch is the user's (F1, F2, A13). A command sets the switch of
//   a component in any state. It has its effect while the component is
//   Running. A stop, a failure and a new start of the component leave the
//   switch as the user set it.
// - G4. A stop with a drain, and a stop at once. When the graph calls `stop`
//   with `StopMode::Drain`, the component drains as under F2: it processes the
//   records that were logged before the stop was asked for, and `stop`
//   returns when the drain is over. A component that is paused drains too,
//   because a pause is a moment of an update and not the wish of a person. One
//   that the user has switched off has no drain: its switch says that no data
//   flows (G3). A stop with `StopMode::Abort`, after a failure or for a change
//   that says stop (`component_state`, rule P5), ends the processing at once. In
//   both cases the component gives back what it had read (A11), so the same
//   component goes on with it when it runs again.
// - G5. An object that is gone. A component whose object is disposed has no
//   position, and no sender keeps a record for it. The buffers of its OUT
//   ports stay for its readers, which finish the records that were logged
//   before it ceased (S1). A component that is removed with drain-then-stop
//   finishes its work first (P5). So a subscriber of it also gets what it
//   sends until then, finishes what it can, and is then Blocked. A component
//   that leaves the graph for good holds no reader back, and neither does a
//   reader of it that has stopped because of that: once it is off, nothing
//   more comes from it until it begins again. So their readers do not wait for
//   them (S1). They go on with what their other senders log, until they finish
//   themselves. So a reader of several components gets what each of those that
//   are removed sends. While such a component only waits, or is paused, its
//   readers wait for it as for every other one: it can go on and send a record
//   with an earlier Source Time, and a join must not overtake that. When
//   such a component begins again, it counts as every other one. When the
//   `stop` of a component that is removed has failed for good, nothing more is
//   taken from it. (That one which only waits still holds its readers is not
//   shown by an example here: it needs more components than the checker can do
//   in a useful time.) With stop, what waits for the component that is removed
//   is not processed, and what its subscribers had not processed of its output
//   is lost. What they had not processed of another sender stays in the buffer
//   of that sender, and they keep their place there (A11), unless that sender
//   is removed too. Apart from what a failure ends (G4), drain-then-stop loses
//   a record in these cases: (1) A reader waits for another sender, which
//   stays in the graph: a person has stopped it, it is paused, has failed or
//   is switched off, its object is gone, or it has still to load its starting
//   data. What the reader had not processed of the sender that leaves is lost.
//   (2) A component does not run when it is removed: it is at rest, also when
//   a person had stopped it, it is starting, or the user has switched it off.
//   It finishes nothing, and what waits for it is lost. (One that is paused
//   finishes like one that is Running: G4.) (3) A component that is removed
//   waits itself, as in (1). What waits for it is lost. (4) A reader of a
//   component that is removed is at rest, is starting or is switched off, has
//   still to load its starting data, or had begun to finish before that
//   component has ended (A12). It does not get the rest. (5) A reader has to
//   begin again, because a sender of it begins again (B7). That one had begun
//   again before the removal, or had stopped for a new object that does not
//   keep its data. Or the reader stays in the graph and its own `stop` has
//   failed for good: then it holds nobody back (P5, P6), and a sender of it
//   can begin again. (Which of them the owner has decided is on the page of
//   the rules, `computation-graph.md`.) While a component works for a removal
//   (P5), no component before it restarts completely (B6): its output would
//   begin again, and that one would lose what it has still to finish (B7).
// - G6. A new object, and the data of the component. A component that
//   keeps its data goes on, and a component that has lost its data begins
//   again. A component that is only stopped and started is the same object
//   with its data: it goes on from where it was, and its numbers continue.
//   Before a planned change the component is asked what gets lost by the
//   change, and it keeps its data when it answers that it can
//   (`unit_flow.qnt`, rule UF2). This model has no planned change: every
//   new object here is one that the graph builds after the old one is
//   gone, and it begins again. It starts by its way of starting (B1 to
//   B3), as in a complete restart (B6). Its output begins again with a new
//   epoch and its numbers begin again, and each of its readers restarts
//   completely (B7, A6). A reader that was still finishing the old output
//   stops finishing it.
// - G7. Every wait has a cause. When nothing more can happen by itself, each
//   component of the graph has processed everything, or the graph names a
//   component at or before it that does not process: one that is not
//   Running, with the cause that `component_state` lists for it, or one
//   whose switch the user has off. The flow never stops by itself.
// - G8. No cycle. Two components that each read the other never get their
//   starting data: each waits for the state of the other (B2, A7). Both are
//   Running and nothing needs fixing, so G7 does not hold. This is why the
//   graph refuses a cycle of connections (`graph_topology.qnt`, rule T1).
// - G9. A reader in error is Failed (`mcg`, rule S3). When a component
//   that is Running has lost its place by a push or a reduce, the graph
//   fails it: it calls `stop` with `StopMode::Abort`, and the component is
//   Failed with a failure that the graph does not retry. The list of what
//   needs fixing names it. A start request of the user ends the error: when
//   the component is Running again, it starts completely (B6). A component
//   that is not Running when it loses its place is failed in this way when
//   it is Running again (S5). So a reader that the user stopped, and that
//   its sender pushed off meanwhile, is Failed first when the user starts
//   it, and a second start request ends the error. The error ends too when
//   the object of the component is gone (G5).
// - G10. When a component takes its place. A component that does not load
//   its starting data from its inputs (B1, B3) takes its place on its inputs
//   (A9) only when each of its senders has an object. Until then it reads
//   nothing, also from a sender that runs, and the graph names the cause of
//   the wait: the sender without an object (G7). So the first object of a
//   sender restarts no reader. A later new object of a component that lost
//   its data still begins again, and its readers restart (G6). The price: a
//   reader of two senders waits until both have an object.
//
// G4 and G5 say what joins the two models where neither of them speaks.
//
// DrasiLib has the stop modes as `StopMode::Drain` and `StopMode::Abort`
// (components/contracts/src/component/lifecycle.rs). The headers of
// `component_state.qnt` and `mcg.qnt` name the other symbols.
//
// Where DrasiLib differs today. No code follows `mcg.qnt` yet, so no code
// follows this model. The headers of the two models list where DrasiLib
// differs from each. Three points are about the joined rules. The first two
// were confirmed in the code on 2026-12-28:
// - G1: a connection in memory is switched off and on with the stop, the
//   failure and the start of its subscriber (`EdgeDelivery`,
//   lib/src/graph/engine/edge_delivery.rs). In G1 the state of the component
//   decides, and the readers get the notice of S1.
// - G5: the connections of a component that is removed are unbound before
//   the component is stopped (`unbind_retiring`,
//   lib/src/graph/engine/controller/reconcile/commit.rs), and what a
//   subscriber that does not run has not read on a deleted connection is
//   erased with it (`ConfigurationChange::erased_unread`,
//   components/contracts/src/configuration_change.rs). In G5 the buffer
//   stays until a new object of the producer begins again.
// - G5: a component that leaves the graph holds its readers like every other
//   one: when it has ceased they wait for it (S1), and the drain of a component
//   that waits has nothing left to do (`World::limit` and
//   `World::settled_once`, graph-flow/src/world.rs). So a reader of two
//   components that one change removes does not get what the second one sends
//   after the end of the first one, although it is drained after both. In G5 a
//   component that leaves holds nobody back from its end on. Shown by tests of
//   DrasiLib on 2026-12-31.
//
// G4 is not another one. In the code the drain of a component that a change
// stops comes before its `stop` hook, and here it is the `stop`. The header of
// `component_state.qnt` says how the steps of the two map.
//
// The environment is that of the two models: the requests for a component,
// the failures of hooks and of processing, the resource that can go away,
// the changes that the outside gives a source, and the commands for the
// switch.
//
// Abstracted away:
// - The logged graph. This model joins `component_state` with `mcg`. The
//   rules that `lcg.qnt` shares with `mcg.qnt` are the same text, and its
//   own rules (the one line of writes and a crash) are not joined here.
// - A connection that does not fit, and why (`graph_topology.qnt`).
// - The buffers of an object that is gone and that no reader can finish any
//   more. The model keeps them until the new object begins again. An
//   implementation can free them earlier: no reader sees the difference.
// - A restart of the process (`mcg`, rule M1) and DrasiLib as a unit
//   (`drasilib_unit.qnt`).
// - A buffer that changes its size (`mcg`, rules S8 and S9). Each buffer
//   keeps the size of its definition here.
// - A drain that an update in place asks for. A pause of
//   `component_state` ends the processing at once here. What waits for the
//   component then is still there when it resumes, and it finishes that when it
//   is stopped with a drain (G4).
//
// Bounds: two or three components, at most two changes of a source, and at
// most two requests, two failures and two commands. REQUESTS and COMMANDS
// name what the user does in an instance.
module graph_flow {
  const N: int                                // the components are 0 to N - 1
  const CONNECTIONS: Set[(int, int, int)]     // (sender, OUT port of the sender, reader)
  const SIZE: (int, int) -> int               // the size of the buffer of each OUT port
  const NO_BOOTSTRAP: Set[int]                // B1: the components that start empty
  const FROM_PROVIDER: Set[int]               // B3: the components that start from a bootstrap provider
  const WINDOW: int                           // C5: the ticks a join waits for a sender that lags
  const CHANGES: int -> int                   // how many changes the outside gives each source
  const TIME: (int, int) -> int               // the Source Time of the change (source, number)
  const AUTO_START: Set[int]                  // the components that are to run when they are added
  const USES: Set[int]                        // the components that are built with the resource
  const RETRY_LIMIT: int
  const WAYS: Set[str]                        // P5: how a change can stop components: "Drain" (drain-then-stop), "Abort" (stop)
  const MAX_REQUESTS: int
  const MAX_FAULTS: int
  // The requests for a component that the user makes: "start", "stop",
  // "pause", "restart", "replace", "remove", "retry", "resource" and
  // "shutdown". Four more words are for a change that removes components:
  // "removeTogether" (one change removes two or more), "removeOnceAllRun" (the
  // same, in a graph that runs), "removeWhilePaused" (the same, after a pause in
  // a graph that runs) and "removeASender" (one that another component takes
  // input from). An addition is always possible, apart from the time in which a
  // component after it works for a removal.
  const REQUESTS: Set[str]
  const OFF_AT_FIRST: Set[int]                // G3: the components whose switch the user has off at first
  const COMMANDS: Set[str]                    // F2: the commands for the switch: "start", "stop", "drain"
  const MAX_COMMANDS: int

  import component_state(
    N = N, INPUTS = CONNECTIONS.map(k => (k._1, k._3)), MISFITS = Set(), USES = USES, AUTO_START = AUTO_START,
    RETRY_LIMIT = RETRY_LIMIT, WAYS = WAYS, MAX_REQUESTS = MAX_REQUESTS, MAX_FAULTS = MAX_FAULTS
  ) as L from "./component_state"

  // In `mcg` the switch of every component is off at first, and `mcg` has no
  // command, failure, restart or start by a person of its own here: this
  // model drives them.
  import mcg(
    N = N, CONNECTIONS = CONNECTIONS, SIZE = SIZE, NO_BOOTSTRAP = NO_BOOTSTRAP, FROM_PROVIDER = FROM_PROVIDER,
    WINDOW = WINDOW, READ_AHEAD = 1, CHANGES = CHANGES, TIME = TIME, SKIPS = Set(),
    OFF_AT_FIRST = 0.to(N - 1), TARGETS = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 0, MAX_RESTARTS = 0,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0
  ) as F from "./mcg"

  // ------------------------------------------------------------------
  // What joins the two models
  // ------------------------------------------------------------------

  type Joint = {
    // G3: the switch as the user set it. `F::w.flow` is its effect: "On"
    // only while the component is Running too.
    on: Set[int],
    // The components whose object the flow has taken note of.
    live: Set[int],
    // G6: the components whose present object has not processed yet.
    fresh: Set[int],
    // G9: the components that the graph has failed because they are in
    // error (S3), until the error ends.
    errors: Set[int],
    // For the checks only: the components whose last command was a stop, and
    // the components that took their place while a sender had no object (G10).
    stopped: Set[int],
    early: Set[int],
    commands: int,
    // G4: the components that were Running when they were paused, as long as
    // they are paused.
    atPause: Set[int],
    // For the checks only: a change that says stop stopped the reader of a
    // connection on which it had its place, with its starting data, and since
    // then no data has flowed through the reader and no person has ended an error
    // of it: how many records of the sender it had processed, and the epoch of the
    // sender then. NOT_CUT for every other connection.
    cut: F::Conn -> Cut,
    // For the checks only (P5): the connections on which a component has still
    // to process something because of a removal with drain-then-stop, and those
    // of them on which that is everything that the sender sends.
    owed: Set[F::Conn],
    owedAll: Set[F::Conn],
  }
  type Cut = { epoch: int, done: int }
  pure val NOT_CUT: Cut = { epoch: -1, done: 0 }
  var g: Joint

  pure val ALL: Set[int] = 0.to(N - 1)
  def comp(c: int): L::Component = L::comp(c)
  def flow(c: int): str = F::w.flow.get(c)
  def runs(c: int): bool = comp(c).state == L::Running
  // The graph called `stop` with `StopMode::Abort` on the component in the
  // last step of a state.
  def aborted(c: int): bool =
    L::s.calls.exists(k => k.component == c and k.hook == L::StopHook and k.arg == L::Abort)

  // G5: the component is removed, and its `stop` has failed for good. Nothing
  // more is taken from it, so it processes no more.
  def isGivenUp(c: int): bool = comp(c).retire == L::Removal and comp(c).state == L::Stopping and comp(c).stalled

  // G5, S1: the component leaves the graph for good: from the step in which its
  // removal is accepted (P5), and until it has a new object, when it is added
  // again.
  def hasLeft(c: int): bool = comp(c).retire == L::Removal or
    (F::w.leaves.contains(c) and (not(comp(c).object) or not(g.live.contains(c))))
  // G5, S1: once it is off, nothing more comes from the component until it
  // begins its output again, so nobody waits for it. It leaves for good, or a
  // sender of it does. When that one has a new object it begins again, and this
  // one has lost its place on it until it has restarted completely (B7). One that
  // had not begun itself yet still holds its readers. So does a paused one: it
  // has still to finish what waits for it (G4).
  def leavesForGood(c: int): bool = not(isAtPause(c)) and or {
    hasLeft(c),
    F::w.phase.get(c) == "Ready" and F::sendersOf(c).exists(d => hasLeft(d)),
    F::w.leaves.contains(c) and F::hasLost(F::w, c),
  }
  def leavingChange(c: int): bool = F::w.leaves.contains(c) != leavesForGood(c)
  // For the checks only: the same from the states alone. So a check does not
  // depend on what the flow was told. (One that stays and had not begun yet when
  // its own sender left does not count: it still holds its readers.)
  def isLeavingOrGone(c: int): bool = {
    def goes(d) = comp(d).retire == L::Removal or comp(d).state == L::NotInGraph
    goes(c) or (F::w.phase.get(c) == "Ready" and F::sendersOf(c).exists(d => goes(d)))
  }
  // The flow knows which components leave. A reader that waited only for such
  // senders goes on.
  def withWhatLeaves: F::World =
    if (ALL.exists(c => leavingChange(c))) F::after(F::w, { ...F::w, leaves: ALL.filter(c => leavesForGood(c)) }) else F::w

  // What the flow has to do for a component after a step of its state.
  // G1, G4: a component that left Running drains, or stops at once. G1, G3:
  // a component that is Running with its switch on starts.
  def flowEvent(c: int): str = {
    val st = comp(c).state
    val drains = st == L::Stopping and not(aborted(c)) and not(isGivenUp(c))
    if (flow(c) == "On" and drains) "drain"
    else if (flow(c) == "On" and st != L::Running) "stop"
    else if (flow(c) == "Draining" and st != L::Running and not(drains)) "stop"
    else if (flow(c) == "Off" and st == L::Running and g.on.contains(c)) "start"
    else if (g.atPause.contains(c) and g.on.contains(c) and drains) "finish"
    else ""
  }
  // G4: the component is paused, and it was Running before that.
  def isAtPause(c: int): bool = Set(L::Quiescing, L::Quiesced).contains(comp(c).state) and comp(c).ready
  def pauseChange(c: int): bool = g.atPause.contains(c) != isAtPause(c)
  // G5, G6: the object of the component is gone, or the component has a new
  // object.
  def objectEvent(c: int): str =
    if (g.live.contains(c) and not(comp(c).object)) "gone"
    else if (not(g.live.contains(c)) and comp(c).object) "new"
    else ""
  // G9: a component is Running and in error. The graph fails it. When the
  // graph has failed it before, a start request has made it Running again,
  // and the error ends.
  def errorEvent(c: int): str =
    if (flowEvent(c) != "" or objectEvent(c) != "" or not(runs(c)) or not(F::inError(F::w, c))) ""
    else if (g.errors.contains(c)) "end"
    else "fail"
  // The components for which the flow has not followed the state yet, or
  // the state has not followed the flow.
  def behind: Set[int] =
    ALL.filter(c => flowEvent(c) != "" or objectEvent(c) != "" or errorEvent(c) != "" or leavingChange(c) or pauseChange(c))
  def inStep: bool = behind == Set()

  // A command of this model is not one of the commands that `mcg` counts.
  pure def notCounted(x: F::World, y: F::World): F::World = { ...y, used: x.used }
  // G5: the component has no position any more, and nothing that it read.
  // G9: it is not in error any more.
  pure def released(x: F::World, c: int): F::World = {
    val y = F::givenBack(x, c)
    { ...y, placed: y.placed.exclude(F::inputsOf(c)), lost: y.lost.exclude(F::inputsOf(c)),
      off: y.off.exclude(F::inputsOf(c)) }
  }
  // G6: the component begins again, as in a complete restart (B6, B7, A6).
  pure def begunAgain(x: F::World, c: int): F::World = {
    val y = F::restarted(x, c)
    { ...y, phase: y.phase.set(c, if (F::isSource(c)) "Ready" else "New") }
  }
  // G10: a component that does not load from its inputs waits for the object
  // of each of its senders before it takes its place on any of them.
  def withoutAnObject(c: int): Set[int] = F::sendersOf(c).filter(d => not(g.live.contains(d)))
  def waitsForAnObject(c: int): bool = not(F::fromInputs(c)) and withoutAnObject(c) != Set()
  // P5: a component does not restart completely (B6) while one after it works
  // for a removal. Its output would begin again, and that one would lose what it
  // has still to finish (B7).
  def restartWaits(c: int): bool =
    ALL.exists(d => L::UPSTREAM.contains((c, d)) and L::worksForARemoval(L::s.components, d))
  // What can still happen by itself in the flow. This is `F::busy`, asked
  // about the flow without the two steps that wait under G10: a component
  // that waits, and whose next step is to take its place, has a phase here
  // that no step begins from. So a step that `mcg` gets later is in it too,
  // unless a component that waits here could take it.
  def without(waiting: Set[int]): F::World =
    { ...F::w, phase: ALL.mapBy(c => if (waiting.contains(c)) "Waiting" else F::w.phase.get(c)) }
  def waitToBegin: Set[int] = ALL.filter(c => waitsForAnObject(c) and (F::canBegin(F::w, c) or F::canFinishLoad(F::w, c)))
  def busyFlow: bool = F::busy(without(waitToBegin))
  // A step of the flow can be taken now. That is less: a complete restart that
  // waits for the end of a removal is still to come.
  def canStep: bool = F::busy(without(waitToBegin.union(ALL.filter(c => restartWaits(c) and F::canRestart(F::w, c)))))

  // ------------------------------------------------------------------
  // For the checks only (P5, G5): what a component still owes for a removal
  // ------------------------------------------------------------------

  def isRemoved(c: int): bool = comp(c).retire == L::Removal
  // A failure ends the work of a component, and so does a `stop` that has failed
  // for good when the component is removed, a change that says stop, a shutdown,
  // a person who stops the component, and the user who switches it off. A push
  // takes the place of a component that is too slow (S3). So nothing is owed any
  // more. A component that stays in the graph and whose `stop` has failed for
  // good still owes what it has, until a sender of it begins again and takes its
  // place (B7).
  def isExcused(c: int): bool = or {
    comp(c).failure != L::NoFailure, isGivenUp(c), comp(c).stalled and F::hasLost(F::w, c), comp(c).aborts,
    L::s.shutdown, not(comp(c).toRun), not(g.on.contains(c)), F::inError(F::w, c),
  }
  // The component finishes its work for a removal, or runs on for it. It is
  // removed, or a sender of it is, and it works, or it is paused (G4), with its
  // starting data and with its place on each input. It is started, or it has
  // just been told to stop.
  def worksForARemoval(k: F::Conn): bool = and {
    isRemoved(k._1) or isRemoved(k._3), flow(k._3) == "On" or g.atPause.contains(k._3),
    L::isActive(comp(k._3).state) or comp(k._3).state == L::Stopping,
    F::w.phase.get(k._3) == "Ready", not(F::hasLost(F::w, k._3)), not(isExcused(k._3)),
  }
  // The component has finished: it processes nothing more, and it is not paused.
  def hasEnded(c: int): bool = flow(c) == "Off" and not(isAtPause(c))
  // S1: a sender of the component has ceased for a reason of its own, or one
  // before it has: a person, a failure, its switch, a pause or a new object, or
  // it has still to load. A removal is no such reason once the sender is off, and
  // neither is an update after which the graph starts it again.
  def ceasedByItself(d: int): bool = and {
    F::w.since.get(d) != -1, not(isLeavingOrGone(d) and hasEnded(d)),
    not(L::isOnItsWay(L::s.components, d)), not(L::waitsForOneOnItsWay(L::s.components, d)),
  }
  // The component has processed what it is to process on `k`, and it has its
  // place there. When it still worked as the removal of the sender began, that
  // is everything, because it finishes after the sender. Otherwise it is every
  // record from before it was told to finish. A sender that has ceased by itself
  // holds the component (S1): then it is only what was logged before that. When
  // the component waits already for another sender, such a one keeps it where it
  // is (S2).
  def isProcessed(k: F::Conn): bool = {
    val n = F::w.done.get(k)
    val told = F::w.drainAt.get(k._3)
    val ceased = F::sendersOf(k._3).filter(d => ceasedByItself(d)).map(d => F::w.since.get(d))
    val limits = if (g.owedAll.contains(k) or told == 0) ceased else ceased.union(Set(told))
    val staysHeld = F::w.mode.get(k._3) == "Held" and ceased != Set() and F::sendersOf(k._3).size() > 1
    and {
      F::w.placed.contains(k),
      g.owedAll.contains(k) implies flow(k._1) == "Off",
      n == F::end(F::w, (k._1, k._2)) or staysHeld or limits.exists(t => F::recordOf(F::w, k, n + 1).at >= t),
    }
  }
  def owedNow: Set[F::Conn] = CONNECTIONS.filter(k => and {
    g.owed.contains(k) or worksForARemoval(k), not(isExcused(k._3)), not(hasEnded(k._3) and isProcessed(k)),
  })
  def owedAllNow: Set[F::Conn] = owedNow.filter(k => g.owedAll.contains(k) or (isRemoved(k._1) and worksForARemoval(k)))
  // The joint record after a step that changes nothing else in it.
  def noted: Joint = { ...g, owed: owedNow, owedAll: owedAllNow }

  // ------------------------------------------------------------------
  // The steps
  // ------------------------------------------------------------------

  action init = all {
    L::init,
    F::init,
    g' = { on: ALL.exclude(OFF_AT_FIRST), live: Set(), fresh: Set(), errors: Set(), stopped: Set(),
           early: Set(), commands: 0, atPause: Set(), cut: CONNECTIONS.mapBy(_ => NOT_CUT), owed: Set(), owedAll: Set() },
  }

  // G9: the graph fails a component that is in error. It calls `stop` with
  // `StopMode::Abort`, and the failure is one that the graph does not retry.
  // This is the failure of `component_state` (its action `fails`), with the
  // error of the flow as its cause, so it is none of the failures that an
  // instance counts.
  action failsForItsError(c: int): bool =
    L::s' = L::after(L::s,
      L::withComponent(c, L::stopping({ ...comp(c), failure: L::Terminal })),
      Set(L::call(c, L::StopHook, comp(c).state, L::Abort)))

  // For the checks only: `cut` after the flow has followed the component `c`,
  // for which it did `a`, and whose object and error changed as `o` and `e` say.
  def cutAfter(c: int, a: str, o: str, e: str): F::Conn -> Cut = CONNECTIONS.mapBy(k =>
    if (k._3 != c) g.cut.get(k)
    else if (a == "start" or o != "" or e == "end") NOT_CUT
    else if (a != "" and aborted(c) and comp(c).aborts and F::w.placed.contains(k) and F::w.phase.get(c) == "Ready")
      { epoch: F::w.epoch.get(k._1), done: F::w.done.get(k) }
    else g.cut.get(k))

  // The flow follows the state of one component, at once: no other step is
  // taken before it. Each component is one step, as each command of `mcg`
  // is, so that each has its own Graph Time. G9: in the same
  // way the state of a component follows its error, and the error ends. The
  // flow counts each error that a start ends (`used.starts`).
  action follow = {
    val c = F::least(behind, N)
    val a = flowEvent(c)
    val o = objectEvent(c)
    val e = errorEvent(c)
    val x0 = withWhatLeaves
    val x1 =
      if (a == "finish") notCounted(F::w, F::commanded(F::commanded(x0, c, "start"), c, "drain"))
      else if (a != "") notCounted(F::w, F::commanded(x0, c, a))
      else x0
    val x2 = if (o == "gone") released(x1, c) else if (o == "new") begunAgain(x1, c) else x1
    val x3 = if (e == "end") F::startedAgain(x2, c) else x2
    all {
      F::w' = if (e == "fail") x0 else F::after(F::w, x3),
      g' = { ...noted,
        atPause: if (isAtPause(c)) g.atPause.union(Set(c)) else g.atPause.exclude(Set(c)),
        live: if (o == "gone") g.live.exclude(Set(c)) else if (o == "new") g.live.union(Set(c)) else g.live,
        fresh: if (o == "new") g.fresh.union(Set(c)) else if (a == "start") g.fresh.exclude(Set(c)) else g.fresh,
        errors: if (e == "fail") g.errors.union(Set(c)) else if (e == "end" or o == "gone") g.errors.exclude(Set(c))
                else g.errors,
        cut: cutAfter(c, a, o, e) },
      if (e == "fail") failsForItsError(c) else L::s' = L::s,
    }
  }

  // G4: `stop` returns when the component does not process any more: its
  // drain is over, or the stop ended the processing at once.
  action stopReturnsAfterTheDrain = {
    nondet c = ALL.oneOf()
    all { flow(c) == "Off", L::stopReturnsOf(c) }
  }

  // What the graph and the components do by themselves, and an addition.
  action stateStep = any {
    L::create, L::createAgain, L::autoStart, L::retryStart, L::beginDispose, L::eraseCompletes, L::releaseResource,
    L::creationReturns, L::creationCleanupReturns, L::creationCleanupFails,
    L::startReturns, L::ranWithoutFailure, L::fails, L::pauseReturns, stopReturnsAfterTheDrain, L::stopFails,
    L::disposeReturns, L::disposeFails,
    L::requestAdd,
  }

  // The user removes a component that another one takes input from.
  action removeASender = {
    nondet c = ALL.filter(d => F::portsOf(d) != Set()).oneOf()
    L::requestRemoveOf(c)
  }

  // Every component runs, and one change removes two or more of them.
  action removeOnceAllRun = all { ALL.forall(c => runs(c)), L::requestRemoveTogether }
  // Every component runs, and the user pauses one. Then one change removes two
  // or more.
  action removeWhilePaused =
    if (L::s.requests == 0) all { ALL.forall(c => runs(c)), L::requestPause }
    else all { ALL.exists(c => isAtPause(c)), L::requestRemoveTogether }

  // The requests of the user for a component. A request for what is already so
  // (`component_state`, rule P9) changes nothing, so it is left out here.
  action request = any {
    all { REQUESTS.contains("start"),
      any { L::requestStart, L::requestStartAgain, L::requestStartDamaged, L::requestStartBlocked, L::requestStartUnbuilt } },
    all { REQUESTS.contains("stop"),
      any { L::requestStop, L::requestStopFailed, L::requestStopBlocked, L::requestStopUnbuilt, L::requestStopDamaged } },
    all { REQUESTS.contains("pause"), any { L::requestPause, L::requestWithdraw, L::requestResume } },
    all { REQUESTS.contains("restart"), L::requestRestart },
    all { REQUESTS.contains("replace"), L::requestReplace },
    all { REQUESTS.contains("remove"), L::requestRemove },
    all { REQUESTS.contains("removeTogether"), L::requestRemoveTogether },
    all { REQUESTS.contains("removeASender"), removeASender },
    all { REQUESTS.contains("removeOnceAllRun"), removeOnceAllRun },
    all { REQUESTS.contains("removeWhilePaused"), removeWhilePaused },
    all { REQUESTS.contains("retry"), any { L::requestCreateAgain, L::requestCleanupAgain } },
    all { REQUESTS.contains("resource"), any { L::requestRemoveResource, L::requestAddResource } },
    all { REQUESTS.contains("shutdown"), L::requestShutdown },
  }

  // For the checks: a component that takes its place on a sender that has no
  // object is noted.
  def notedEarly(c: int): Joint =
    if (F::sendersOf(c).exists(d => not(comp(d).object))) { ...noted, early: g.early.union(Set(c)) } else noted
  // G10: the steps `begin` and `finishLoad` of `mcg`, for a component that
  // does not wait for the object of a sender.
  action begin = {
    nondet c = ALL.oneOf()
    all {
      not(waitsForAnObject(c)), F::canBegin(F::w, c),
      F::w' = F::after(F::w, F::begun(F::w, c)),
      g' = notedEarly(c),
    }
  }
  action finishLoad = {
    nondet c = ALL.oneOf()
    all {
      not(waitsForAnObject(c)), F::canFinishLoad(F::w, c),
      F::w' = F::after(F::w, F::loaded(F::w, c)),
      g' = notedEarly(c),
    }
  }

  // P5: the step `restart` of `mcg`, for a component that does not wait.
  action restart = {
    nondet c = ALL.oneOf()
    all { not(restartWaits(c)), F::canRestart(F::w, c), F::w' = F::after(F::w, F::restarted(F::w, c)) }
  }

  // The steps of the data: those of `mcg`, without its commands, its
  // failures, its restart of the process, its start by a person and its
  // changes of a size. Two of them wait under G10.
  action dataStep = any {
    all {
      any {
        F::create, F::take, F::process, F::hold, F::openStreams, restart,
        F::finishDrain, F::tick,
      },
      g' = noted,
    },
    begin,
    finishLoad,
  }

  // G3, F2: a command sets the switch of a component of the graph, in any
  // state. It has its effect now only when the component is Running.
  action command = {
    nondet c = ALL.oneOf()
    nondet what = Set("start", "stop", "drain").oneOf()
    all {
      g.commands < MAX_COMMANDS,
      COMMANDS.contains(what),
      comp(c).state != L::NotInGraph,
      // F2: a stop is valid while a drain runs too, and it ends the drain at once.
      if (what == "start") not(g.on.contains(c)) else (g.on.contains(c) or (what == "stop" and flow(c) == "Draining")),
      g' = { ...noted,
        on: if (what == "start") g.on.union(Set(c)) else g.on.exclude(Set(c)),
        fresh: if (what == "start" and runs(c)) g.fresh.exclude(Set(c)) else g.fresh,
        stopped: if (what == "stop") g.stopped.union(Set(c)) else g.stopped.exclude(Set(c)),
        cut: if (what == "start" and runs(c)) cutAfter(c, "start", "", "") else g.cut,
        commands: g.commands + 1 },
      F::w' = if (runs(c)) F::after(F::w, notCounted(F::w, F::commanded(F::w, c, what))) else F::w,
      L::s' = L::s,
    }
  }

  action step =
    if (not(inStep)) follow
    else any {
      all { any { stateStep, request }, F::w' = F::w, g' = noted },
      all { dataStep, L::s' = L::s },
      command,
    }

  // ------------------------------------------------------------------
  // The checks. Each names the rules that it tests.
  // ------------------------------------------------------------------

  // [G1, G3, G4, S6, F1] The flow is as the states say. The switch of the flow is
  // on exactly in a component that is Running and that the user has on. A
  // drain runs only in a component that is Running, or whose `stop` has not
  // returned. So a component that is at rest in any other state processes
  // nothing, and a `stop` with a drain returns only after the drain.
  val dataFlowsOnlyThroughARunningComponent = inStep implies ALL.forall(c => and {
    (flow(c) == "On") == (runs(c) and g.on.contains(c)),
    flow(c) == "Draining" implies (runs(c) or comp(c).state == L::Stopping),
  })

  // [G3] The switch of a component is the user's. Only a command changes it:
  // no state, no failure and no stop sets it.
  val theSwitchIsTheUsers = g.commands == 0 implies g.on == ALL.exclude(OFF_AT_FIRST)

  // [F2] A stop has its effect at once, also while a drain runs. A component
  // that is Running and whose last command was a stop has its switch off.
  val aComponentThatTheUserStoppedIsOff = g.stopped.forall(c => runs(c) implies flow(c) == "Off")

  // [G1, G2] Every rule of `mcg` that is a rule of both graphs holds, with
  // the states of `component_state` in the place of the commands and the
  // failures of `mcg`.
  val theRulesOfTheFlowHold = F::theSharedRulesHold

  // [G2] Every property of `component_state` holds while data flows.
  val theRulesOfTheStatesHold = and {
    L::documentedTransitions, L::onlyAChangeOfAHostFailsAtRest,
    L::hooksOnlyWhereValid, L::initializationFailureOnlyFromCreating,
    L::stateMatchesObject, L::stoppedCanStart, L::blockedWaitsForInput, L::activeHasItsInputs,
    L::failureIsShown, L::damagedObjectNeverStarted, L::retiringNeverActive, L::retriesWithinLimit,
    L::savedStateKeptUntilRemoval, L::resourceOutlivesObjects, L::shutdownLeavesNoObject,
    L::aShutdownCallsAFailedCleanupAgain,
    L::nothingToFixRunsWhatItCan, L::everyWaitIsExplained, L::causeIsOwnOrAbsentProducerOrHeldResource,
    L::aStartOfAFailedComponentThatCannotStartIsRecorded,
    L::needsFixingMatchesTheStates, L::whatLeavesNeedsOnlyItsCleanUp, L::startedHasNoCause, L::entryHoldsBackWhatWaits,
    L::fixIsAValidRequest, L::noStartOrStopAfterFailedCreation, L::onlyAPendingNodeWaitsForItsChange,
    L::oneStepChangesOneComponent,
    L::callNamesTheStateBefore, L::stoppingCallsStop, L::onlyAFailureAborts, L::aChangeStopsInItsWay,
    L::onlyAStopOfAChangeAborts, L::graphCountsItsRetries,
    L::creationFailedAfterItsCleanup, L::removalErasesSavedState,
    L::aProducerThatLeavesBlocksItsSubscribers, L::aProducerThatLeavesFinishesFirst, L::aComponentFinishesInItsTurn,
    L::noUpdateDuringARemoval, L::aProducerThatLeavesStaysWhileItIsRead, L::aRemovalIsInProgressUntilItEnds,
    L::aRemovalThatWaitsIsACauseForItsSubscribers,
    L::noStartOrStopWhileItStops, L::aRequestForWhatIsAlreadySoChangesNothing,
  }

  // G9: the one step of a state that this model adds.
  action anErrorFailsAComponent = {
    val c = F::least(behind, N)
    all { not(inStep), errorEvent(c) == "fail", failsForItsError(c) }
  }
  // [G2] Each step of a state is a step of `component_state`, or the
  // failure of a component that is in error (G9).
  temporal onlyStepsOfTheStates = always((any { L::step, anErrorFailsAComponent }).orKeep(L::s))

  // [G5] A component without an object has no position and has read
  // nothing: no sender keeps a record for it. It is not in error (the error
  // rule).
  val aComponentWithoutAnObjectHoldsNoPlace = inStep implies ALL.forall(c => comp(c).object or and {
    flow(c) == "Off",
    F::inputsOf(c).forall(k => not(F::w.placed.contains(k)) and not(F::w.lost.contains(k)) and not(F::w.off.contains(k))),
    F::w.inside.get(c) == [],
    not(g.errors.contains(c)),
  })

  // [G5, P5] A sender that is removed with drain-then-stop finishes its work
  // first, and what it sends until then reaches its reader. A reader that is
  // Blocked behind a sender that has left the graph, or whose `stop` has failed
  // for good, and that has kept its place, has processed every record of that
  // sender, unless a change that says stop has stopped the reader. That holds
  // also for a reader of a second sender that leaves too, or that has stopped
  // because its own sender leaves. A second sender that stays and has ceased by
  // itself, because a person has stopped it for example, or that has still to
  // load, still holds the reader (S1). Then what the reader has not processed is
  // lost with the sender that leaves. (This is stated where nothing else stops a
  // reader.)
  val aReaderGetsAllThatARemovedSenderSent = inStep implies CONNECTIONS.forall(k =>
    and {
      comp(k._1).state == L::NotInGraph or isGivenUp(k._1), comp(k._3).state == L::Blocked, F::w.placed.contains(k),
      g.cut.get(k) == NOT_CUT,
      F::sendersOf(k._3).forall(s => isLeavingOrGone(s) or F::w.since.get(s) == -1),
    } implies F::w.done.get(k) == F::end(F::w, (k._1, k._2)))

  // [G5, S3] A reader that was told to finish because its sender is removed is
  // not too slow for that sender: the sender has ceased, so no push takes the
  // place of the reader. (Stated where the one above is.)
  val aReaderIsNotTooSlowForARemovedSender = inStep implies ALL.forall(c =>
    comp(c).state == L::Blocked implies not(F::inError(F::w, c)))

  // [G4, G5, P5] A change that says stop ends the processing of a component at
  // once. Until it runs again it processes no record, also none of a sender
  // that the change removes. (When the user has switched it off meanwhile, it
  // processes nothing either until the user starts it.)
  val aComponentThatStopsAtOnceProcessesNothingMore = CONNECTIONS.forall(k =>
    g.cut.get(k).epoch == F::w.epoch.get(k._1) implies F::w.done.get(k) == g.cut.get(k).done)

  // [G5, A11, P5] It keeps its place on each of its inputs, as every reader that
  // is stopped. So what it had not processed of a sender that stays is there
  // when it runs again. Only a push of that sender can take the place (S3), or
  // a new beginning of that sender (B7). After a push the component is in error,
  // until a person ends that with a start, also while its switch is off: then it
  // has no place, and begins again (G9). (A component that was still loading its
  // starting data has processed nothing, and loads again when it runs: B2.)
  val aComponentThatStopsAtOnceKeepsItsPlace = CONNECTIONS.forall(k =>
    g.cut.get(k).epoch == F::w.epoch.get(k._1) implies (F::w.placed.contains(k) or F::w.off.contains(k)))

  // [G5, P5] A component that takes input from components that are removed is
  // told to finish after the last of them has ended, and it waits for none of
  // them. So when it has finished itself, it has processed every record of each
  // of them, and it has its place there. That holds for a component with several
  // senders, and for a short cut. (This speaks of a component that works, or is
  // paused, with its starting data and its place on each input when the removal
  // of the sender begins. When it has begun to finish before that, what comes
  // after that is lost. A sender that has ceased by itself, or after one that
  // has, or that has still to load, holds it (S1): then it has processed what was
  // logged before that, and the rest is lost. When a second sender ceases by
  // itself while it waits, it goes on waiting, and has processed only what was
  // logged before the first one ceased (S2). One that has ceased because of a
  // removal does not hold it.)
  val aReaderFinishesTheOutputOfEachRemovedSender = inStep implies
    owedNow.forall(k => g.owedAll.contains(k) implies not(hasEnded(k._3)))

  // [G5, P5] A component that is removed finishes the records that wait for it.
  // When it has finished, it has its place and has processed each record from
  // before it was told to finish. (This speaks of a component that works, or is
  // paused, with its starting data and its place on each input when its removal
  // begins. What waits for one that is at rest or is starting then is lost, and
  // so is what waits for one that the user has switched off. A sender that has
  // ceased by itself holds it, as above.)
  val aRemovedComponentFinishesWhatWaitsForIt = inStep implies
    owedNow.forall(k => g.owedAll.contains(k) or not(hasEnded(k._3)))

  // [S1, G4, G5] A paused component holds its readers, also while it is being
  // removed: it has still to finish what waits for it. So no reader processes
  // what was logged after the pause.
  val aPausedComponentHoldsItsReaders = inStep implies CONNECTIONS.forall(k =>
    isAtPause(k._1) implies F::noticed(F::w, k._3) <= F::w.since.get(k._1))

  // [G5, P5] Nothing more is taken from a component whose removal waits because
  // its `stop` has failed for good: it processes no more.
  val nothingIsTakenFromASenderThatIsGivenUp = inStep implies ALL.forall(c => isGivenUp(c) implies flow(c) == "Off")

  // [G9, S3] A component that the graph has failed for its error is in
  // error until a start request has made it Running again. While it is
  // Failed, the list of what needs fixing names it, unless it is being
  // removed: then it does not run again (P13).
  val aComponentThatFailedForItsErrorIsNamed = g.errors.forall(c => and {
    F::inError(F::w, c),
    (comp(c).state == L::Failed and comp(c).retire != L::Removal) implies L::needsFixing.exists(k => k.root == c),
  })

  // [G9, S3, S5] The graph never starts a component that is in
  // error again by itself. An error ends with a start only after a request
  // of the user: the flow has counted no more such starts than the user
  // has made requests.
  val onlyARequestOfTheUserEndsAnError = F::w.used.starts <= L::s.requests

  // [G6] A new object that has not processed yet has nothing of the object
  // before it: no step, no record in its buffers and no position.
  val aNewObjectBeginsAgain = ALL.forall(c => not(g.fresh.contains(c)) or and {
    flow(c) != "On",
    F::w.steps.get(c) == 0,
    F::portsOf(c).forall(p => F::w.buf.get(p) == [] and F::w.base.get(p) == 0),
    F::inputsOf(c).forall(k => not(F::w.placed.contains(k))),
    F::w.inside.get(c) == [],
  })

  // [G7, S1, S2, S3, B5, B6, F2] The flow never stops by itself. Whenever
  // nothing more can happen in the flow by itself, no drain is still
  // running, and each component has processed everything or has, at or
  // before it, a component whose flow is not on.
  val theFlowNeverStopsByItself = not(inStep) or busyFlow or F::workIsDone(F::w)

  // Nothing more can happen by itself, in the states or in the flow.
  def atRest: bool = inStep and not(busyFlow) and L::graphStatus == L::Settled and not(L::s.shutdown)
  // `d` does not process, and the graph says so: the user has its switch
  // off, or it is not Running and `component_state` lists a cause for it.
  def hasANamedCause(d: int): bool = or {
    runs(d) and not(g.on.contains(d)),
    not(runs(d)) and comp(d).state != L::NotInGraph and L::causesOf(d) != Set(),
  }

  // [G7] The graph names why. When nothing more can happen by itself, each
  // component has processed everything, or a component at or before it has
  // a cause that the graph names.
  val everyWaitHasACauseThatTheGraphNames = atRest implies ALL.forall(c => or {
    comp(c).state == L::NotInGraph,
    F::upToDate(F::w, c),
    F::above(c).exists(d => hasANamedCause(d)),
  })

  // [G10] A component that does not load from its inputs takes its place on
  // them only when each of its senders has an object. A component that loads
  // from its inputs could never take it before: each sender must run to give
  // its state (B2, A7).
  val aPlaceIsTakenOnlyWhenEachSenderHasAnObject = g.early == Set() and ALL.forall(c =>
    (F::fromInputs(c) and F::w.phase.get(c) == "Loading") implies withoutAnObject(c) == Set())

  // [G10] The first object of a component restarts no reader: before it, no
  // reader has a place on the component, so none has a place to lose.
  val theFirstObjectOfASenderRestartsNoReader = CONNECTIONS.forall(k =>
    F::w.epoch.get(k._1) >= 1 or (not(F::w.placed.contains(k)) and not(F::w.lost.contains(k))))

  // The component is Running with its switch on, and waits under G10.
  def waitsToBegin(c: int): bool = and {
    runs(c), flow(c) == "On", F::w.phase.get(c) != "Ready", not(F::inError(F::w, c)), waitsForAnObject(c) }

  // [G7, G10] The graph names the cause of a wait for an object. When nothing
  // more can happen by itself and a component waits for the object of a
  // sender, each sender without an object has a cause that the graph names.
  val aWaitForAnObjectHasThatSenderAsItsCause = atRest implies ALL.forall(c =>
    waitsToBegin(c) implies withoutAnObject(c).forall(d => hasANamedCause(d)))

  // [S1, G10] The notice goes on down the graph, also while a component waits
  // for the object of a sender. The check of `mcg` with this name says
  // nothing about such a moment: there a component that can begin is busy.
  val theNoticeGoesOnAlsoDuringAWaitForAnObject =
    not(inStep) or busyFlow or ALL.forall(r => F::w.since.get(r) != -1 or F::inputsOf(r).forall(k =>
      F::w.since.get(k._1) == -1 or F::isOver(F::w, k._1)))

  def allRun: bool = ALL.forall(c => runs(c))
  def allDone: bool = ALL.forall(c => F::upToDate(F::w, c))

  // [G8] A graph without a cycle gets its starting data. Whenever every
  // component is Running with its switch on, nothing needs fixing and
  // nothing more can happen, every component has processed everything. Two
  // components that read each other break this (`graph_flow_cycle`): each
  // waits for the state of the other, and nothing names a cause.
  val aGraphWithoutACycleGetsItsStartingData =
    (atRest and allRun and L::needsFixing == Set() and g.on == ALL) implies allDone

  // [G4, A12] No drain is stuck. Whenever no step of the data can be taken,
  // no `stop` still waits for its drain: the drain is over, and `stop` can
  // return.
  val noDrainIsStuck = (inStep and not(canStep)) implies
    ALL.forall(c => not(comp(c).state == L::Stopping and not(comp(c).stalled) and flow(c) != "Off"))

  // [G4] `stop` returns only after the drain: a component that left
  // Stopping in the last step of a state does not drain any more.
  val stopReturnsOnlyAfterTheDrain = ALL.forall(c =>
    (L::s.before.get(c) == L::Stopping and comp(c).state != L::Stopping) implies flow(c) != "Draining")

  // The components that have begun their output a second time.
  def begunASecondTime: Set[int] = ALL.filter(c => F::w.epoch.get(c) >= 2)
  // [G6, B7, S3] One change disturbs only what reads the changed component.
  // After one request, one failure or one command, one of the components
  // that begin their output again is first, and each other one reads it, at
  // once or through others. No component above it and none beside it
  // begins again. (The removal of a resource that two components were built
  // with changes two components, and so does a change that removes two which do
  // not read each other.)
  val oneChangeDisturbsOnlyWhatReadsIt =
    (L::s.requests + L::s.faults + g.commands <= 1 and (USES.size() <= 1 or not(REQUESTS.contains("resource")))
      and not(REQUESTS.contains("removeOnceAllRun"))) implies or {
      begunASecondTime == Set(),
      begunASecondTime.exists(x => begunASecondTime.forall(c => F::above(c).contains(x))),
    }

  // Every check that must hold in every state, together.
  val allTheRulesHold = and {
    dataFlowsOnlyThroughARunningComponent, theRulesOfTheFlowHold, theRulesOfTheStatesHold,
    aComponentWithoutAnObjectHoldsNoPlace, aNewObjectBeginsAgain, theFlowNeverStopsByItself,
    everyWaitHasACauseThatTheGraphNames, aGraphWithoutACycleGetsItsStartingData,
    noDrainIsStuck, stopReturnsOnlyAfterTheDrain, oneChangeDisturbsOnlyWhatReadsIt, theSwitchIsTheUsers,
    aComponentThatStopsAtOnceProcessesNothingMore, aComponentThatStopsAtOnceKeepsItsPlace,
    nothingIsTakenFromASenderThatIsGivenUp, aReaderFinishesTheOutputOfEachRemovedSender, aPausedComponentHoldsItsReaders,
    aRemovedComponentFinishesWhatWaitsForIt,
    aComponentThatTheUserStoppedIsOff,
    aComponentThatFailedForItsErrorIsNamed, onlyARequestOfTheUserEndsAnError,
    aPlaceIsTakenOnlyWhenEachSenderHasAnObject, theFirstObjectOfASenderRestartsNoReader,
    aWaitForAnObjectHasThatSenderAsItsCause, theNoticeGoesOnAlsoDuringAWaitForAnObject,
  }

  // ------------------------------------------------------------------
  // Things finish. Each check here is about a whole run, not about one
  // state. It holds for every run in which no step that the graph or a
  // component can take by itself stays untaken for ever. The user can make
  // any request at any time, and can stop making requests at any time.
  // ------------------------------------------------------------------

  // The steps that the graph and the components take by themselves: every
  // step but a request of the user, a command and a failure.
  action ownStep =
    if (not(inStep)) follow
    else any {
      all {
        any {
          L::create, L::createAgain, L::autoStart, L::retryStart, L::beginDispose, L::eraseCompletes, L::releaseResource,
          L::creationReturns, L::creationCleanupReturns, L::startReturns, L::ranWithoutFailure, L::pauseReturns,
          stopReturnsAfterTheDrain, L::disposeReturns,
        },
        F::w' = F::w, g' = noted,
      },
      all { dataStep, L::s' = L::s },
    }

  // Nothing is in progress: the flow has followed the states, no step of
  // the data can be taken, and the graph has no step of its own to take.
  def quiet: bool = inStep and not(busyFlow) and not(L::changing)
  // A component that is paused waits for a request.
  def paused: bool = ALL.exists(c => comp(c).state == L::Quiesced)

  // [G4, F2] Every stop returns. A component whose `stop` is running leaves
  // Stopping, or its `stop` has failed and it waits for a request. So every
  // drain that a stop began ends.
  temporal everyStopReturns = weakFair(ownStep, (L::s, F::w, g)) implies
    ALL.forall(c => always(comp(c).state == L::Stopping implies
      eventually(comp(c).state != L::Stopping or comp(c).stalled)))

  // [G7] The graph comes to rest. Whatever the user does, the time comes
  // when nothing is in progress, or a paused component waits for a request.
  temporal theGraphComesToRest =
    weakFair(ownStep, (L::s, F::w, g)) implies always(eventually(quiet or paused))

  // Witness. The same without the steps that the graph and the components
  // take by themselves: a run in which they stay untaken never comes to rest.
  temporal theGraphComesToRestWithNoStepTaken = always(eventually(quiet or paused))

  // [G2, S2, G8] Every wait ends once its cause is fixed. If the time comes
  // from which every component is Running with its switch on, the time
  // comes from which every component has processed everything.
  temporal aWaitEndsWhenItsCauseIsFixed = weakFair(ownStep, (L::s, F::w, g)) implies
    (eventually(always(allRun and g.on == ALL)) implies eventually(always(allDone)))

  // ------------------------------------------------------------------
  // Witnesses. Each says that something never happens, and is expected to
  // be violated: the model can do it.
  // ------------------------------------------------------------------

  def waitsForASender(r: int): bool = runs(r) and flow(r) == "On" and F::w.mode.get(r) == "Held"

  // G9. A component is Failed because a sender took its place.
  val noComponentFailsForItsError = g.errors == Set()
  // G9. A start request ends the error of a component, the component
  // starts completely, and the whole work is done.
  val noWorkIsDoneAfterAnError = not(inStep and F::w.used.starts >= 1 and allRun and allDone)
  // G9, S5. A component fails and its sender goes on. The graph starts
  // the component again, and then fails it for its error.
  val noComponentIsInErrorWhenItComesBack = not(ALL.exists(c => g.errors.contains(c) and comp(c).retries >= 1))
  // G2. A reader is Running before its sender has an object.
  val noReaderRunsBeforeItsSender =
    not(CONNECTIONS.exists(k => runs(k._3) and comp(k._1).state != L::NotInGraph and not(comp(k._1).built)))
  // G2. A reader is Running and waits while its sender is stopped by request.
  val noReaderWaitsForAStoppedSender =
    not(CONNECTIONS.exists(k => waitsForASender(k._3) and comp(k._1).state == L::Stopped and not(comp(k._1).toRun)))
  // G2. A reader is Running and waits while its sender has failed.
  val noReaderWaitsForAFailedSender =
    not(CONNECTIONS.exists(k => waitsForASender(k._3) and comp(k._1).state == L::Failed))
  // G2. The whole work is done after a request stopped a component and
  // another started it again: the readers went on by themselves.
  val noWorkIsDoneAfterAStopAndAStart = not(inStep and L::s.requests >= 2 and allRun and allDone)
  // G2. The whole work is done after a component failed and the graph
  // started it again.
  val noWorkIsDoneAfterAFailure = not(inStep and L::s.faults >= 1 and allRun and allDone)
  // G2. The whole work is done in a run with a failure, a stop and a start.
  val noWorkIsDoneAfterAFailureAndAStop =
    not(inStep and L::s.faults >= 1 and L::s.requests >= 2 and allRun and allDone)
  // G4. A component processes a record while its `stop` has not returned.
  val noComponentProcessesWhileItStops =
    not(ALL.exists(c => comp(c).state == L::Stopping and flow(c) == "Draining" and F::canProcess(F::w, c)))
  // G5. A subscriber is Blocked for a producer that left the graph, and it
  // has finished the output of that producer.
  val noSubscriberFinishesTheOutputOfARemovedProducer =
    not(inStep and CONNECTIONS.exists(k => and {
      comp(k._1).state == L::NotInGraph, comp(k._3).state == L::Blocked, F::w.steps.get(k._3) > 0,
      F::w.placed.contains(k), F::w.done.get(k) == F::end(F::w, (k._1, k._2)) }))
  // G5. A reader is Running and has taken a record that its sender logged
  // after the sender was told to finish, because it is removed.
  val noReaderTakesWhatIsSentDuringARemoval =
    not(inStep and CONNECTIONS.exists(k => and {
      comp(k._1).retire == L::Removal, comp(k._1).state == L::Stopping, flow(k._1) == "Draining", comp(k._3).state == L::Running,
      F::w.placed.contains(k), F::w.done.get(k) < F::w.read.get(k),
      F::recordOf(F::w, k, F::w.read.get(k)).at >= F::w.drainAt.get(k._1) }))
  // G5, P5. Two senders of a component are removed, and one of them has
  // ceased. The component has taken a record that the other one sent after
  // that.
  def goesOnAfter(k: F::Conn, j: F::Conn): bool = and {
    k._3 == j._3, isLeavingOrGone(k._1), flow(k._1) == "Off", F::w.placed.contains(j), F::w.done.get(j) < F::w.read.get(j),
    F::recordOf(F::w, j, F::w.read.get(j)).at >= F::w.since.get(k._1) }
  val noReaderGoesOnAfterOneOfItsSenders =
    not(inStep and CONNECTIONS.exists(k => CONNECTIONS.exists(j => isLeavingOrGone(j._1) and goesOnAfter(k, j))))
  // G5. The same with a record of a sender that stays in the graph.
  val noReaderGoesOnWithASenderThatStays =
    not(inStep and CONNECTIONS.exists(k => CONNECTIONS.exists(j => not(isLeavingOrGone(j._1)) and goesOnAfter(k, j))))
  // G5. The same with a record of another sender, after a sender has ceased
  // that stays in the graph and whose own sender leaves.
  val noReaderGoesOnBesideOneThatLostItsSender =
    not(inStep and CONNECTIONS.exists(k => CONNECTIONS.exists(j =>
      not(isRemoved(k._1)) and comp(k._1).state != L::NotInGraph and isLeavingOrGone(k._1) and goesOnAfter(k, j))))
  // P5. A component stays in the graph while its sender leaves, and its `stop`
  // has failed for good. The sender is added again. The user has that `stop`
  // tried again before the sender has an object, and a record still waits.
  val noStopIsTriedAgainBeforeTheNewObject = not(inStep and CONNECTIONS.exists(k => and {
    L::s.requests == 2, comp(k._1).state == L::Creating, comp(k._3).state == L::Stopping, not(comp(k._3).stalled),
    flow(k._3) == "Draining", F::w.placed.contains(k), F::w.done.get(k) < F::end(F::w, F::portOf(k)) }))
  // G4, G5. A component that is removed is paused, its sender has still to
  // finish, and a record waits for the component.
  val noComponentLeavesFromItsPause = not(inStep and CONNECTIONS.exists(k => and {
    isRemoved(k._1), isRemoved(k._3), isAtPause(k._3), L::finishesItsWork(comp(k._1)),
    F::w.placed.contains(k), F::w.done.get(k) < F::end(F::w, F::portOf(k)) }))
  // G5. A sender pushes all its changes while a reader that had processed
  // a record is not in the graph.
  val noSenderGoesOnWithoutARemovedReader =
    not(CONNECTIONS.exists(k => and {
      comp(k._3).state == L::NotInGraph, F::w.steps.get(k._3) > 0, runs(k._1),
      F::isSource(k._1), F::w.made.get(k._1) == CHANGES.get(k._1) }))
  // G6. A sender and its reader have both begun their output a second
  // time, and the whole work is done. Where only one request removes or
  // replaces a component, the sender has the new object, and the reader
  // restarted completely because of it.
  val noReaderRestartsForANewObjectOfItsSender =
    not(inStep and allRun and allDone and CONNECTIONS.exists(k => F::w.epoch.get(k._1) >= 2 and F::w.epoch.get(k._3) >= 2))
  // G2, G5. A reader is Running and waits while its sender has no object:
  // the sender waits for the resource that it was built with.
  val noReaderWaitsForASenderWithoutItsObject =
    not(CONNECTIONS.exists(k => waitsForASender(k._3) and comp(k._1).state == L::Pending and comp(k._1).built))
  // G10. The graph is at rest, and a component is Running and waits for the
  // object of a sender. It has no place on any sender.
  val noReaderWaitsForTheObjectOfASender = not(atRest and ALL.exists(c => waitsToBegin(c)))
  // G10. A wait for an object ends. The last step of a state gave a sender
  // its first object. Its reader was Running before that step, so it waited,
  // and now it has its place.
  val noWaitForAnObjectEnds =
    not(inStep and CONNECTIONS.exists(k => and {
      not(F::fromInputs(k._3)), runs(k._3), F::w.placed.contains(k), F::w.epoch.get(k._1) == 1,
      L::s.before.get(k._1) == L::Creating, comp(k._1).object }))
  // G10. A component waits for the object of one sender while another sender
  // of it processes: the price of the rule.
  val noReaderWaitsWhileAnotherSenderProcesses =
    not(inStep and ALL.exists(c => waitsToBegin(c) and F::sendersOf(c).exists(d => F::normal(F::w, d))))
  // G6. A component has a second object, and the whole work is done.
  val noWorkIsDoneWithASecondObject =
    not(inStep and allRun and allDone and ALL.exists(c => F::w.epoch.get(c) >= 2))
  // G3. A component is Running with its switch off.
  val noRunningComponentIsSwitchedOff = not(inStep and ALL.exists(c => runs(c) and not(g.on.contains(c))))
  // G3. A command for a component that is not Running has its effect
  // later: the component is Running and processes after a start command
  // that came while it was not Running.
  val noCommandHasItsEffectLater =
    not(inStep and g.commands > 0 and ALL.exists(c => OFF_AT_FIRST.contains(c) and runs(c) and flow(c) == "On" and F::w.steps.get(c) > 0))
  // F2. A stop ends a drain: a component is Running and stopped, and it has not
  // processed a record that was logged before the drain was asked for.
  val noStopEndsADrain = not(ALL.exists(c => g.stopped.contains(c) and runs(c) and F::inputsOf(c).exists(k =>
    if (F::w.placed.contains(k) and F::w.done.get(k) < F::end(F::w, F::portOf(k)))
      F::recordOf(F::w, k, F::w.done.get(k) + 1).at < F::w.drainAt.get(c)
    else false)))
  // G7. The graph is at rest, a component has not processed everything,
  // and the graph names a component before it as the cause.
  val noWaitHasACauseBeforeIt =
    not(atRest and ALL.exists(c => runs(c) and g.on.contains(c) and not(F::upToDate(F::w, c))
      and F::above(c).exclude(Set(c)).exists(d => hasANamedCause(d))))
  // G5, P5. A change that says stop removes a sender: it and its reader stop at
  // once. The reader had not processed a record of it, and that one is lost:
  // the sender has left the graph, and the reader is Blocked.
  val noRecordIsLostWithASenderThatStopsAtOnce =
    not(inStep and CONNECTIONS.exists(k => and {
      comp(k._1).state == L::NotInGraph, comp(k._3).state == L::Blocked, g.cut.get(k).epoch == F::w.epoch.get(k._1),
      F::w.placed.contains(k), F::w.done.get(k) < F::end(F::w, (k._1, k._2)) }))
  // G5, P5. The component that is removed had not processed a record that waited
  // for it, and it does not any more.
  val noComponentLeavesWithARecordToProcess =
    not(inStep and CONNECTIONS.exists(k => and {
      comp(k._3).retire == L::Removal, comp(k._3).aborts, F::w.placed.contains(k),
      F::w.done.get(k) < F::end(F::w, (k._1, k._2)) }))
  // G4. A component was paused when its removal began, and it finishes the
  // record that waits for it.
  val noPausedComponentFinishes =
    not(inStep and CONNECTIONS.exists(k => and {
      comp(k._3).retire == L::Removal, L::s.before.get(k._3) == L::Quiesced, flow(k._3) == "Draining",
      F::w.done.get(k) < F::end(F::w, (k._1, k._2)) }))
  // G5, G3. The user has switched a component off, it is removed, and the record
  // that waits for it is lost.
  val noComponentLeavesSwitchedOff =
    not(inStep and CONNECTIONS.exists(k => and {
      comp(k._3).retire == L::Removal, comp(k._3).state == L::Stopping, not(g.on.contains(k._3)), flow(k._3) == "Off",
      F::w.placed.contains(k), F::w.done.get(k) < F::end(F::w, (k._1, k._2)) }))
  // G5, A11. A reader of two senders is Blocked because a change that says stop
  // has removed one of them. The other one runs, and a record of it waits for
  // the reader.
  val noRecordWaitsAtTheOtherSender =
    not(inStep and CONNECTIONS.exists(k => CONNECTIONS.exists(j => and {
      j._3 == k._3, comp(k._1).state == L::NotInGraph, comp(k._3).state == L::Blocked, runs(j._1),
      g.cut.get(j).epoch == F::w.epoch.get(j._1), F::w.placed.contains(j),
      F::w.done.get(j) < F::end(F::w, (j._1, j._2)) })))
  // G5, P5. The `stop` of a component that is removed has failed for good, and
  // it has not processed a record that waited for it.
  val noSenderIsGivenUpWithARecordToProcess =
    not(inStep and CONNECTIONS.exists(k => and {
      isGivenUp(k._3), F::w.placed.contains(k), F::w.done.get(k) < F::end(F::w, (k._1, k._2)) }))
  // G4. A change that says stop restarts a component that had not processed
  // everything. It runs again, and goes on with the record that it had not
  // processed.
  val noRestartGoesOnWhereItStopped =
    not(CONNECTIONS.exists(k => and {
      runs(k._3), L::s.before.get(k._3) == L::Starting, not(inStep), g.cut.get(k).epoch == F::w.epoch.get(k._1),
      F::w.done.get(k) < F::end(F::w, (k._1, k._2)) }))
  // G3, G4. A change that says stop restarts a component, and the user switches
  // it off meanwhile. It is Running again, and a record waits for it until the
  // user starts it.
  val noRestartEndsWithTheSwitchOff =
    not(inStep and CONNECTIONS.exists(k => and {
      runs(k._3), not(g.on.contains(k._3)), g.cut.get(k).epoch == F::w.epoch.get(k._1), F::w.placed.contains(k),
      F::w.done.get(k) < F::end(F::w, (k._1, k._2)) }))
  // G3, G9. A person ends the error of a component while its switch is off. It
  // has no place, and begins again when the user switches it on.
  val noErrorEndsWithTheSwitchOff =
    not(inStep and F::w.used.starts > 0 and ALL.exists(c => runs(c) and not(g.on.contains(c)) and F::hasLost(F::w, c)))
  // The whole work is done with every component Running.
  val noWorkIsDone = not(inStep and allRun and allDone)
  // G2, S1. Two readers of one sender both wait for it, and a reader of
  // both waits too: the notice goes on down the graph.
  val noNoticeReachesTheReaderOfBoth =
    not(ALL.exists(c => F::sendersOf(c).size() >= 2 and waitsForASender(c) and F::sendersOf(c).forall(r => waitsForASender(r))))
  // G6, B7. A component that reads two components begins again because one
  // of the two did, while the other did not.
  val noRestartComesFromOneOfTwoSenders =
    not(inStep and allRun and allDone and ALL.exists(c => F::w.epoch.get(c) >= 2
      and F::sendersOf(c).exists(a => F::w.epoch.get(a) >= 2) and F::sendersOf(c).exists(b => F::w.epoch.get(b) == 1)))
}


// The pair `orders` (0) -> `big-orders` (1). The components are added,
// built and started in any order. The switch of `big-orders` is off at
// first, and the user gives up to two commands for a switch.
// check: graph_flow_start invariant allTheRulesHold holds
// check: graph_flow_start temporal onlyStepsOfTheStates holds
// check: graph_flow_start temporal everyStopReturns holds
// check: graph_flow_start temporal theGraphComesToRest holds
// check: graph_flow_start temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_start temporal theGraphComesToRestWithNoStepTaken violated -- witness: the components are added, and then no step is taken
// check: graph_flow_start invariant noReaderRunsBeforeItsSender violated -- witness: `big-orders` is Running before `orders` is built
// check: graph_flow_start invariant noRunningComponentIsSwitchedOff violated -- witness: `big-orders` is Running and its switch is off
// check: graph_flow_start invariant noCommandHasItsEffectLater violated -- witness: the start command comes before `big-orders` is Running, and has its effect when it is
// check: graph_flow_start invariant noWorkIsDone violated -- witness: both are Running and `big-orders` has processed every change
// check: graph_flow_start invariant noComponentFailsForItsError violated -- witness: the switch of `big-orders` is off, `orders` goes on, and the graph fails `big-orders`
module graph_flow_start {
  import graph_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2),
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 0, MAX_FAULTS = 0,
    REQUESTS = Set(), OFF_AT_FIRST = Set(1), COMMANDS = Set("start", "stop", "drain"), MAX_COMMANDS = 2
  ).*
}

// The same pair. The user makes up to two requests for a component: a
// stop, a start, a pause, a restart or a shutdown. The user also gives one
// command for a switch.
// check: graph_flow_stop invariant allTheRulesHold holds
// check: graph_flow_stop temporal everyStopReturns holds
// check: graph_flow_stop temporal theGraphComesToRest holds
// check: graph_flow_stop temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_stop invariant noReaderWaitsForAStoppedSender violated -- witness: `orders` is stopped by request, and `big-orders` is Running and waits
// check: graph_flow_stop invariant noWorkIsDoneAfterAStopAndAStart violated -- witness: `orders` is started again, and `big-orders` goes on by itself
// check: graph_flow_stop invariant noComponentProcessesWhileItStops violated -- witness: `big-orders` finishes its work while its `stop` has not returned
// check: graph_flow_stop invariant noWaitHasACauseBeforeIt violated -- witness: `big-orders` has not processed everything, and the graph names `orders`, which is not to run
module graph_flow_stop {
  import graph_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2),
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 2, MAX_FAULTS = 0,
    REQUESTS = Set("stop", "start", "pause", "restart", "shutdown"), OFF_AT_FIRST = Set(),
    COMMANDS = Set("start", "stop", "drain"), MAX_COMMANDS = 1
  ).*
}

// The same pair, with the switch of each component on at first. The user
// gives up to two commands: a drain or a stop. So a stop can come while a
// drain runs.
// check: graph_flow_drain_stop invariant allTheRulesHold holds
// check: graph_flow_drain_stop temporal everyStopReturns holds
// check: graph_flow_drain_stop temporal theGraphComesToRest holds
// check: graph_flow_drain_stop temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_drain_stop invariant noStopEndsADrain violated -- witness: `big-orders` drains, the user stops it, and a record from before the drain is still to process
module graph_flow_drain_stop {
  import graph_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2),
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 0, MAX_FAULTS = 0,
    REQUESTS = Set(), OFF_AT_FIRST = Set(), COMMANDS = Set("drain", "stop"), MAX_COMMANDS = 2
  ).*
}

// The same pair. A hook or the processing of a component can fail, twice in
// all. The graph tries a failed component again once by itself. After that
// the user makes the request that fixes it.
// check: graph_flow_failure invariant allTheRulesHold holds
// check: graph_flow_failure temporal everyStopReturns holds
// check: graph_flow_failure temporal theGraphComesToRest holds
// check: graph_flow_failure temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_failure invariant noReaderWaitsForAFailedSender violated -- witness: `orders` has failed, and `big-orders` is Running and waits
// check: graph_flow_failure invariant noWorkIsDoneAfterAFailure violated -- witness: the failed component is started again, and the work is done
// check: graph_flow_failure invariant noWorkIsDoneAfterAnError violated -- witness: `big-orders` is too slow and is Failed, the user starts it, it starts completely, and the work is done
module graph_flow_failure {
  import graph_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2),
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 2,
    REQUESTS = Set("start", "retry"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// The same pair. The user stops and starts a component, and a hook or the
// processing of a component can fail once: a stop and a failure in one run.
// check: graph_flow_stop_failure invariant allTheRulesHold holds
// check: graph_flow_stop_failure temporal everyStopReturns holds
// check: graph_flow_stop_failure temporal theGraphComesToRest holds
// check: graph_flow_stop_failure temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_stop_failure invariant noWorkIsDoneAfterAFailureAndAStop violated -- witness: a component fails, the user stops and starts a component, and the whole work is done
module graph_flow_stop_failure {
  import graph_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2),
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 2, MAX_FAULTS = 1,
    REQUESTS = Set("stop", "start"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// The same pair. `big-orders` starts empty (B1). `orders` is built with the
// resource. The user makes up to two requests: the removal of a component,
// which can then be added again, a new object for a component, or the
// removal of the resource and its return.
// check: graph_flow_remove invariant allTheRulesHold holds
// check: graph_flow_remove temporal everyStopReturns holds
// check: graph_flow_remove temporal theGraphComesToRest holds
// check: graph_flow_remove temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_remove invariant noSubscriberFinishesTheOutputOfARemovedProducer violated -- witness: `orders` left the graph, and `big-orders` finished its output and is Blocked
// check: graph_flow_remove invariant noSenderGoesOnWithoutARemovedReader violated -- witness: `big-orders` left the graph, and `orders` pushes all its changes
// check: graph_flow_remove invariant noReaderRestartsForANewObjectOfItsSender violated -- witness: `orders` has a new object, and `big-orders` restarts completely
// check: graph_flow_remove invariant noReaderWaitsForASenderWithoutItsObject violated -- witness: `orders` waits in Pending for the resource, and `big-orders` is Running and waits
// check: graph_flow_remove invariant noWorkIsDoneWithASecondObject violated -- witness
// check: graph_flow_remove invariant noReaderWaitsForTheObjectOfASender violated -- witness: `orders` waits in Pending for the resource and has no object, and `big-orders` is Running, has no place and waits
// check: graph_flow_remove invariant noWaitForAnObjectEnds violated -- witness: `big-orders` is Running first, `orders` gets its first object, and `big-orders` takes its place
module graph_flow_remove {
  import graph_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 2), NO_BOOTSTRAP = Set(1), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2),
    AUTO_START = Set(0, 1), USES = Set(0), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 2, MAX_FAULTS = 0,
    REQUESTS = Set("remove", "replace", "resource"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// The pair once more. The user pauses a component or switches it off, and
// removes one. A component that is paused finishes the records that wait for it,
// and one that is switched off does not.
// check: graph_flow_pause invariant allTheRulesHold holds
// check: graph_flow_pause temporal everyStopReturns holds
// check: graph_flow_pause invariant noPausedComponentFinishes violated -- witness: `big-orders` is paused, an order waits for it, and it processes that order when it is removed
// check: graph_flow_pause invariant noComponentLeavesSwitchedOff violated -- witness: `big-orders` is switched off and removed, and the order that waits for it is lost
module graph_flow_pause {
  import graph_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 2), NO_BOOTSTRAP = Set(1), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2),
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 2, MAX_FAULTS = 0,
    REQUESTS = Set("remove", "pause"), OFF_AT_FIRST = Set(), COMMANDS = Set("stop"), MAX_COMMANDS = 1
  ).*
}

// The chain `orders` (0) -> `big-orders` (1) -> `email` (2). The user pauses a
// component, and one change then removes two or all of them. A paused one still
// holds its reader, until its sender has finished and it finishes itself.
// check: graph_flow_pause_chain invariant allTheRulesHold holds
// check: graph_flow_pause_chain invariant noComponentLeavesFromItsPause violated -- witness: `big-orders` is paused with a change to process, and one change removes it and `orders`
module graph_flow_pause_chain {
  import graph_flow(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1), NO_BOOTSTRAP = Set(1, 2), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1, 2), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 2, MAX_FAULTS = 0,
    REQUESTS = Set("removeWhilePaused"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// The pair `orders` (0) -> `big-orders` (1). The user removes `orders` and can
// add it again. The `stop` of a component can fail, and then it has failed for
// good: the user has it tried again.
// check: graph_flow_remove_retry invariant allTheRulesHold holds
// check: graph_flow_remove_retry temporal theGraphComesToRest holds
// check: graph_flow_remove_retry invariant noStopIsTriedAgainBeforeTheNewObject violated -- witness: `big-orders` finishes the change of the first `orders` while the next one is built
module graph_flow_remove_retry {
  import graph_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 2, MAX_FAULTS = 1,
    REQUESTS = Set("remove", "retry"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// A chain: `orders` (0) -> `big-orders` (1) -> `email` (2). `email` starts
// from a bootstrap provider (B3). The user removes one component, and can
// add it again.
// check: graph_flow_chain invariant allTheRulesHold holds
// check: graph_flow_chain temporal everyStopReturns holds
// check: graph_flow_chain temporal theGraphComesToRest holds
// check: graph_flow_chain temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_chain invariant noWaitHasACauseBeforeIt violated -- witness: `orders` left the graph, `big-orders` is Blocked and names it, and `email` is Running and has `big-orders` as its cause
// check: graph_flow_chain invariant noReaderRestartsForANewObjectOfItsSender violated -- witness: the restart goes on down the chain
// check: graph_flow_chain invariant noWaitForAnObjectEnds violated -- witness: `email` has the data of its provider first, `big-orders` gets its first object, and `email` takes its place
module graph_flow_chain {
  import graph_flow(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(2), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2),
    AUTO_START = Set(0, 1, 2), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    REQUESTS = Set("remove"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// The chain once more. The buffer of `big-orders` holds one record. The user
// removes one component, and can add it again. When `big-orders` is removed,
// it finishes the orders that it has, and `email` gets each result.
// check: graph_flow_remove_drain invariant allTheRulesHold holds
// check: graph_flow_remove_drain invariant aReaderGetsAllThatARemovedSenderSent holds
// check: graph_flow_remove_drain invariant aReaderIsNotTooSlowForARemovedSender holds
// check: graph_flow_remove_drain temporal everyStopReturns holds
// check: graph_flow_remove_drain temporal theGraphComesToRest holds
// check: graph_flow_remove_drain temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_remove_drain invariant noReaderTakesWhatIsSentDuringARemoval violated -- witness: `big-orders` is removed and finishes its work, and `email` reads what it still sends
// check: graph_flow_remove_drain invariant noSubscriberFinishesTheOutputOfARemovedProducer violated -- witness: the producer left the graph, and its subscriber finished its output and is Blocked
module graph_flow_remove_drain {
  import graph_flow(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 2, (1, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2),
    AUTO_START = Set(0, 1, 2), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    REQUESTS = Set("remove"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// Two senders that are removed by two changes: `left` (0) and `right` (1) feed
// `joined` (2). The user removes one of the two, and then the other one.
// check: graph_flow_two_senders invariant allTheRulesHold holds
// check: graph_flow_two_senders invariant aReaderIsNotTooSlowForARemovedSender holds
// check: graph_flow_two_senders invariant noReaderGoesOnAfterOneOfItsSenders violated -- witness: both leave, `left` has ceased, and `joined` takes what `right` sent after that
// check: graph_flow_two_senders invariant noReaderGoesOnWithASenderThatStays violated -- witness: `left` leaves and has ceased, `right` stays, and `joined` takes what `right` sent after that
module graph_flow_two_senders {
  import graph_flow(
    N = 3, CONNECTIONS = Set((0, 0, 2), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 1, 2 -> 0), TIME = Map((0, 1) -> 1, (1, 1) -> 2),
    AUTO_START = Set(0, 1, 2), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 2, MAX_FAULTS = 0,
    REQUESTS = Set("removeASender"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// A short cut: `orders` (0) -> `big-orders` (1) -> `joined` (2), and `orders` ->
// `joined`. One change removes two or three of them.
// check: graph_flow_short_cut invariant allTheRulesHold holds
// check: graph_flow_short_cut invariant aReaderGetsAllThatARemovedSenderSent holds
// check: graph_flow_short_cut invariant aReaderIsNotTooSlowForARemovedSender holds
// check: graph_flow_short_cut temporal everyStopReturns holds
// check: graph_flow_short_cut temporal theGraphComesToRest holds
// check: graph_flow_short_cut invariant noReaderGoesOnAfterOneOfItsSenders violated -- witness: `orders` has ceased, and `joined` takes what `big-orders` sent after that
module graph_flow_short_cut {
  import graph_flow(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2), (0, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1, 2), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    REQUESTS = Set("removeTogether"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// The two ways of a change (`component_state`, rule P5). The pair `orders` (0)
// -> `big-orders` (1). The user makes one request for a change: a restart, a
// new object or the removal of a component, with drain-then-stop or with stop.
// check: graph_flow_ways invariant allTheRulesHold holds
// check: graph_flow_ways temporal everyStopReturns holds
// check: graph_flow_ways temporal theGraphComesToRest holds
// check: graph_flow_ways temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_ways invariant noRecordIsLostWithASenderThatStopsAtOnce violated -- witness: `orders` is removed with stop, and a change that `big-orders` had not processed is lost
// check: graph_flow_ways invariant noComponentLeavesWithARecordToProcess violated -- witness: `big-orders` is removed with stop, and does not process the change that waits for it
// check: graph_flow_ways invariant noRestartGoesOnWhereItStopped violated -- witness: `big-orders` is restarted with stop, and runs again with the change that it had not processed still to come
// check: graph_flow_ways invariant noSubscriberFinishesTheOutputOfARemovedProducer violated -- witness: with drain-then-stop `big-orders` finishes the output of `orders`
module graph_flow_ways {
  import graph_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 2), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2),
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain", "Abort"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    REQUESTS = Set("remove", "replace", "restart"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// The same pair, with a change that says stop and the switch of the user. The
// buffer of `orders` holds one change. The user restarts a component with stop,
// starts one that has failed, and can switch a component off and on meanwhile.
// check: graph_flow_ways_switch invariant allTheRulesHold holds
// check: graph_flow_ways_switch temporal everyStopReturns holds
// check: graph_flow_ways_switch temporal theGraphComesToRest holds
// check: graph_flow_ways_switch invariant noRestartEndsWithTheSwitchOff violated -- witness: `big-orders` is restarted with stop and switched off, and the change that waits for it waits for the user's start
// check: graph_flow_ways_switch invariant noErrorEndsWithTheSwitchOff violated -- witness: `orders` pushes `big-orders` off its place, and a person ends that error while the switch is off
module graph_flow_ways_switch {
  import graph_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2),
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Abort"), MAX_REQUESTS = 2, MAX_FAULTS = 0,
    REQUESTS = Set("restart", "start"), OFF_AT_FIRST = Set(), COMMANDS = Set("start", "stop"), MAX_COMMANDS = 2
  ).*
}

// The chain `orders` (0) -> `big-orders` (1) -> `email` (2) with the two ways
// and one failure. The user removes one component. Its `stop` can fail, and
// then it has failed for good: nothing more is taken from the component.
// check: graph_flow_ways_chain invariant allTheRulesHold holds
// check: graph_flow_ways_chain invariant aReaderGetsAllThatARemovedSenderSent holds
// check: graph_flow_ways_chain invariant aReaderIsNotTooSlowForARemovedSender holds
// check: graph_flow_ways_chain temporal everyStopReturns holds
// check: graph_flow_ways_chain temporal theGraphComesToRest holds
// check: graph_flow_ways_chain invariant noReaderTakesWhatIsSentDuringARemoval violated -- witness: `big-orders` is removed with drain-then-stop, and `email` reads what it still sends
// check: graph_flow_ways_chain invariant noSenderIsGivenUpWithARecordToProcess violated -- witness: the `stop` of `big-orders` fails for good while an order waits for it
// check: graph_flow_ways_chain invariant noComponentLeavesWithARecordToProcess violated -- witness: `big-orders` is removed with stop, and does not process the order that waits for it
module graph_flow_ways_chain {
  import graph_flow(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1, 2), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain", "Abort"), MAX_REQUESTS = 1, MAX_FAULTS = 1,
    REQUESTS = Set("remove"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// Two senders with the two ways: `left` (0) and `right` (1) feed `joined` (2).
// The user removes one component. When `left` is removed with stop, `joined`
// stops at once, and what `right` has for it waits there.
// check: graph_flow_ways_join invariant allTheRulesHold holds
// check: graph_flow_ways_join temporal everyStopReturns holds
// check: graph_flow_ways_join temporal theGraphComesToRest holds
// check: graph_flow_ways_join invariant noRecordWaitsAtTheOtherSender violated -- witness: `left` left the graph, `joined` is Blocked, and a record of `right` waits for it
// check: graph_flow_ways_join invariant noRecordIsLostWithASenderThatStopsAtOnce violated -- witness: a record of `left` that `joined` had not processed is lost
module graph_flow_ways_join {
  import graph_flow(
    N = 3, CONNECTIONS = Set((0, 0, 2), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 1,
    CHANGES = Map(0 -> 1, 1 -> 1, 2 -> 0), TIME = Map((0, 1) -> 1, (1, 1) -> 2),
    AUTO_START = Set(0, 1, 2), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain", "Abort"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    REQUESTS = Set("remove"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// Two senders: `left` (0) and `right` (1) feed `joined` (2). The user stops
// a component by request, and starts it again.
// check: graph_flow_fan_in invariant allTheRulesHold holds
// check: graph_flow_fan_in temporal everyStopReturns holds
// check: graph_flow_fan_in temporal theGraphComesToRest holds
// check: graph_flow_fan_in temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_fan_in invariant noReaderWaitsForAStoppedSender violated -- witness: `left` is stopped by request, and `joined` is Running and waits
// check: graph_flow_fan_in invariant noWorkIsDoneAfterAStopAndAStart violated -- witness: `left` is started again, and `joined` goes on by itself
module graph_flow_fan_in {
  import graph_flow(
    N = 3, CONNECTIONS = Set((0, 0, 2), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 1,
    CHANGES = Map(0 -> 1, 1 -> 1, 2 -> 0), TIME = Map((0, 1) -> 1, (1, 1) -> 2),
    AUTO_START = Set(0, 1, 2), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 2, MAX_FAULTS = 0,
    REQUESTS = Set("stop", "start"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// Two readers of one source that both start empty (B1): `orders` (0) is read
// by `audit` (1) and `email` (2). The user makes one request: a removal or a
// new object. Without G10 the first object of `orders` restarts both
// readers, with no request from anyone.
// check: graph_flow_empty_readers invariant allTheRulesHold holds
// check: graph_flow_empty_readers temporal everyStopReturns holds
// check: graph_flow_empty_readers temporal theGraphComesToRest holds
// check: graph_flow_empty_readers temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_empty_readers invariant noWaitForAnObjectEnds violated -- witness: `audit` is Running before `orders` has an object, and takes its place when `orders` has one
// check: graph_flow_empty_readers invariant noReaderRestartsForANewObjectOfItsSender violated -- witness: a later new object of `orders` still restarts its readers
module graph_flow_empty_readers {
  import graph_flow(
    N = 3, CONNECTIONS = Set((0, 0, 1), (0, 0, 2)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(1, 2), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1, 2), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    REQUESTS = Set("remove", "replace"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// `left` (0) and `right` (1) feed `joined` (2), which starts empty. `left`
// is built with the resource. The user can remove the resource and add it
// again, so `left` can be without an object while `right` processes.
// check: graph_flow_empty_join invariant allTheRulesHold holds
// check: graph_flow_empty_join temporal theGraphComesToRest holds
// check: graph_flow_empty_join temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_empty_join invariant noReaderWaitsForTheObjectOfASender violated -- witness: `left` waits in Pending for the resource, `joined` is Running and waits, and the graph names `left`
// check: graph_flow_empty_join invariant noReaderWaitsWhileAnotherSenderProcesses violated -- witness: `right` processes, `left` has no object, and `joined` reads nothing yet
// check: graph_flow_empty_join invariant noWaitForAnObjectEnds violated -- witness: `left` gets its first object, and `joined` takes its place on `left` and `right`
module graph_flow_empty_join {
  import graph_flow(
    N = 3, CONNECTIONS = Set((0, 0, 2), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1), NO_BOOTSTRAP = Set(2), FROM_PROVIDER = Set(), WINDOW = 1,
    CHANGES = Map(0 -> 1, 1 -> 1, 2 -> 0), TIME = Map((0, 1) -> 1, (1, 1) -> 2),
    AUTO_START = Set(0, 1, 2), USES = Set(0), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 2, MAX_FAULTS = 0,
    REQUESTS = Set("resource"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// The example of the rules page: `orders` (0) is read by `big-orders` (1)
// and `rush-orders` (2), and `all-orders` (3) reads both. The user makes one
// request for a component: a stop, a start, a removal or a new object. A
// removed component can be added again.
// check: graph_flow_diamond invariant allTheRulesHold holds
// check: graph_flow_diamond invariant noNoticeReachesTheReaderOfBoth violated -- witness: `orders` is stopped, `big-orders` and `rush-orders` wait, and so does `all-orders`
// check: graph_flow_diamond invariant noRestartComesFromOneOfTwoSenders violated -- witness: `big-orders` has a new object, `all-orders` begins again, and `rush-orders` goes on
// check: graph_flow_diamond invariant noWorkIsDone violated -- witness
module graph_flow_diamond {
  import graph_flow(
    N = 4, CONNECTIONS = Set((0, 0, 1), (0, 0, 2), (1, 0, 3), (2, 0, 3)),
    SIZE = Map((0, 0) -> 1, (1, 0) -> 1, (2, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 1,
    CHANGES = Map(0 -> 1, 1 -> 0, 2 -> 0, 3 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1, 2, 3), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    REQUESTS = Set("stop", "start", "remove", "replace"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// The whole-run checks of the diamond, in one example for each kind of
// request so that each ends in a few minutes. The user makes one request in
// the diamond, so each of its runs is a run of one of these examples: here
// the request is a stop or a start.
// check: graph_flow_diamond_stop temporal everyStopReturns holds
// check: graph_flow_diamond_stop temporal theGraphComesToRest holds
// check: graph_flow_diamond_stop temporal aWaitEndsWhenItsCauseIsFixed holds
module graph_flow_diamond_stop {
  import graph_flow(
    N = 4, CONNECTIONS = Set((0, 0, 1), (0, 0, 2), (1, 0, 3), (2, 0, 3)),
    SIZE = Map((0, 0) -> 1, (1, 0) -> 1, (2, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 1,
    CHANGES = Map(0 -> 1, 1 -> 0, 2 -> 0, 3 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1, 2, 3), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    REQUESTS = Set("stop", "start"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// Here the request is a removal.
// check: graph_flow_diamond_remove temporal theGraphComesToRest holds
// check: graph_flow_diamond_remove temporal aWaitEndsWhenItsCauseIsFixed holds
module graph_flow_diamond_remove {
  import graph_flow(
    N = 4, CONNECTIONS = Set((0, 0, 1), (0, 0, 2), (1, 0, 3), (2, 0, 3)),
    SIZE = Map((0, 0) -> 1, (1, 0) -> 1, (2, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 1,
    CHANGES = Map(0 -> 1, 1 -> 0, 2 -> 0, 3 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1, 2, 3), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    REQUESTS = Set("remove"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// Here every component runs, and one change removes two or more of the four.
// `orders` and `rush-orders` leave, for example, and `big-orders` stays. It has
// finished first, and `all-orders` still gets the last result of `rush-orders`.
// check: graph_flow_diamond_remove_together invariant allTheRulesHold holds
// check: graph_flow_diamond_remove_together invariant noReaderGoesOnBesideOneThatLostItsSender violated -- witness: `big-orders` has ceased because `orders` leaves, and `all-orders` takes what `rush-orders` sent after that
module graph_flow_diamond_remove_together {
  import graph_flow(
    N = 4, CONNECTIONS = Set((0, 0, 1), (0, 0, 2), (1, 0, 3), (2, 0, 3)),
    SIZE = Map((0, 0) -> 1, (1, 0) -> 1, (2, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0, 2 -> 0, 3 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1, 2, 3), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    REQUESTS = Set("removeOnceAllRun"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// The same example once more, for the one whole-run check that needs the
// most time. In one run with the two above it took 14 of the 15 minutes
// that a run has.
// check: graph_flow_diamond_remove_stops temporal everyStopReturns holds
module graph_flow_diamond_remove_stops {
  import graph_flow(
    N = 4, CONNECTIONS = Set((0, 0, 1), (0, 0, 2), (1, 0, 3), (2, 0, 3)),
    SIZE = Map((0, 0) -> 1, (1, 0) -> 1, (2, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 1,
    CHANGES = Map(0 -> 1, 1 -> 0, 2 -> 0, 3 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1, 2, 3), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    REQUESTS = Set("remove"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// Here the request is a new object.
// check: graph_flow_diamond_replace temporal everyStopReturns holds
// check: graph_flow_diamond_replace temporal theGraphComesToRest holds
// check: graph_flow_diamond_replace temporal aWaitEndsWhenItsCauseIsFixed holds
module graph_flow_diamond_replace {
  import graph_flow(
    N = 4, CONNECTIONS = Set((0, 0, 1), (0, 0, 2), (1, 0, 3), (2, 0, 3)),
    SIZE = Map((0, 0) -> 1, (1, 0) -> 1, (2, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 1,
    CHANGES = Map(0 -> 1, 1 -> 0, 2 -> 0, 3 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1, 2, 3), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    REQUESTS = Set("replace"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// The chain `orders` (0) -> `big-orders` (1) -> `email` (2), with a stop in
// the middle of it. The user makes up to two requests: a stop, a start or a
// restart. Nothing fails here: a failure on the chain is the next example.
// check: graph_flow_chain_stop invariant allTheRulesHold holds
// check: graph_flow_chain_stop temporal everyStopReturns holds
// check: graph_flow_chain_stop temporal theGraphComesToRest holds
// check: graph_flow_chain_stop temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_chain_stop invariant noComponentProcessesWhileItStops violated -- witness: `big-orders` drains while `email` reads it
// check: graph_flow_chain_stop invariant noWorkIsDoneAfterAStopAndAStart violated -- witness
module graph_flow_chain_stop {
  import graph_flow(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2),
    AUTO_START = Set(0, 1, 2), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 2, MAX_FAULTS = 0,
    REQUESTS = Set("stop", "start", "restart"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// The same chain. A component can fail once, and the graph retries it once.
// The user makes no request.
// check: graph_flow_chain_failure invariant allTheRulesHold holds
// check: graph_flow_chain_failure temporal everyStopReturns holds
// check: graph_flow_chain_failure temporal theGraphComesToRest holds
// check: graph_flow_chain_failure temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_chain_failure invariant noReaderWaitsForAFailedSender violated -- witness: a component of the chain has failed, and its reader is Running and waits
// check: graph_flow_chain_failure invariant noComponentIsInErrorWhenItComesBack violated -- witness: a component fails, its sender goes on, the graph starts it again and then fails it for its error
module graph_flow_chain_failure {
  import graph_flow(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2),
    AUTO_START = Set(0, 1, 2), USES = Set(), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 0, MAX_FAULTS = 1,
    REQUESTS = Set(), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}

// A graph that the design refuses (G8): two components that read each
// other. The rules of the states and of the flow hold, and the flow stops
// with nothing to fix.
// check: graph_flow_cycle invariant theRulesOfTheStatesHold holds
// check: graph_flow_cycle invariant theRulesOfTheFlowHold holds
// check: graph_flow_cycle temporal everyStopReturns holds
// check: graph_flow_cycle temporal theGraphComesToRest holds
// check: graph_flow_cycle temporal aWaitEndsWhenItsCauseIsFixed violated -- witness: with a cycle both are Running with their switches on for ever, and neither gets its starting data
// check: graph_flow_cycle invariant aGraphWithoutACycleGetsItsStartingData violated -- witness: with a cycle both are Running and nothing needs fixing, and neither gets its starting data: each waits for the state of the other
module graph_flow_cycle {
  import graph_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1), (1, 0, 0)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 0, 1 -> 0), TIME = Map(),
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 0, MAX_FAULTS = 0,
    REQUESTS = Set(), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).*
}
