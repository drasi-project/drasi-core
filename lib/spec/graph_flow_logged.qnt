// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// The graph and its logged flow together: the states of
// `component_state.qnt` and the data flow of `lcg.qnt` on one graph, which
// changes and crashes while data flows.
//
// This model states a design, like the two models it joins. It imports both
// whole. Every step of the state of a component is an action of
// `component_state`, and every step of the data is an action of `lcg`. The
// model adds only what joins them. `graph_flow.qnt` does the same for a
// graph that logs none of its data, and this model keeps its rules G1 to G4,
// G7, G9 and G10. It differs where `disk` makes a difference: what a new object
// of a component begins with, what a removal does, and a crash.
//
// The rules LG1 to LG6 are what the rules of the two models give when they
// are put together, and each names the rules that it comes from.
//
// The example: `orders` is a source and `big-orders` reads it. `email` is a
// reaction that reads `big-orders`. `disk` is the store.
//
// What it describes:
// - LG1 (from G1, G3, G4 and A14). The flow follows the states as in
//   `graph_flow`: data flows through a component only while it is Running
//   and its switch is on, and a `stop` with a drain returns after the drain.
//   A component that is paused drains too, and one that the user has switched
//   off does not (G4). A `stop` for a change that says stop ends the processing
//   at once (G4), and nothing more is taken from a component whose removal waits
//   because its `stop` has failed for good (G5). A component that leaves the
//   graph, or that has stopped because its sender leaves, holds no reader back,
//   and no component restarts completely while one after it works for a removal
//   (G5). Each change of the flow that follows a state goes onto the line of writes,
//   as a command does. While the flow has not followed the states, only `disk`
//   takes a step.
// - LG2 (from P10 and L4). A new object goes on. The data of a component
//   outlives its object. A new object of a component that stayed in the
//   graph goes on from the positions, the buffers and the numbers that the
//   graph has for it. It begins no new epoch, and no reader loses its place.
//   (In a graph that logs nothing a new object begins again, unless its
//   component keeps its data at a planned change: G6.)
// - LG3 (from P9, P10 and G5). Only a removal erases. When a component
//   leaves the graph, the graph releases its positions, through the line of
//   writes. A component that is added again begins again, with a new epoch.
// - LG4 (from L4 and A16). A crash. The process ends at any moment and
//   starts again. Then no component has an object: every node of the graph
//   is Pending, is built again, and starts if it is to run. The data is as
//   `disk` has it, and each new object goes on from there (LG2). A component
//   whose beginning `disk` does not have begins again, with the same epoch.
//   No operation in progress, no failure on record and no count of retries
//   outlives the crash, and neither does the way in which a change stops
//   components (P5): after a crash nothing is left to drain (A13). A component
//   that has its place on `disk` keeps it. One that has none waits until each
//   of its senders is built again (G10).
// - LG5 (an assumption). The definition is not on the line of writes. Which
//   components are in the graph, which are to run, and each switch as the
//   user set it are kept by the configuration store at once. A crash takes
//   none of that back.
// - LG6 (from G9, LG2, LG3 and LG4). A reader that is in error. The graph
//   fails a component that is Running and in error (S3), and a start request
//   of the user ends the error, as in `graph_flow`. The end of the error
//   goes onto the line of writes (A14). The error is a part of the data of
//   the component: a new object does not end it, a removal does, and after
//   a crash it is as `disk` has it. The failure on record does not outlive
//   the object or the crash, so the graph fails the component again when it
//   is Running again.
//
// What DrasiLib has today. Read in the code on 2027-01-01. The flow core follows
// the rules of this model with the `GraphFlow` of a logged graph
// (`GraphFlow::logged`, graph-flow/src/graph_flow.rs), and runs of this model
// replay on it (graph-flow/tests/flow/replay.rs). The runner gives it what the
// log of the store has when a process begins (`Runner::logged`,
// graph-runner/src/runner.rs), and the controller of the graph opens that log
// (lib/src/graph/engine/controller/data_flow/logged.rs). A host gets a logged
// graph with `graph` in its definition (the test `m1_a_host_gets_a_logged_graph`).
//
// Where DrasiLib differs today. The headers of `component_state.qnt` and
// `lcg.qnt` list where DrasiLib differs from the two models that this one
// joins, and the point under rule G4 in the header of `graph_flow.qnt` is here
// too (LG1). Read in the code on 2027-01-01:
// - LG4: a process begins, and nobody can say which ports a component has,
//   because its plugin is missing or refuses the stored settings. DrasiLib keeps
//   its data and its place in the flow, and builds no object for it in this
//   process, also when a later definition repairs it (`PlaceHolder`,
//   lib/src/graph/engine/controller/data_flow.rs; the test
//   `lg2_a_place_holder_stays_one_until_the_next_process`). Here it is built as
//   soon as its parts are there.
//
// Abstracted away:
// - What the two models leave out.
// - A crash during a shutdown, and a crash while the graph releases the
//   resource.
// - The time that the process is down, and what the outside does in it.
//
// Bounds: the instances have two or three components, one or two changes of
// a source, `disk` at most one step behind, at most two requests, one
// failure, two commands and one crash. Each buffer keeps the size of its
// definition (`mcg`, rules S8 and S9, are not joined here).
module graph_flow_logged {
  const N: int                                // the components are 0 to N - 1
  const CONNECTIONS: Set[(int, int, int)]     // (sender, OUT port of the sender, reader)
  const SIZE: (int, int) -> int               // the size of the buffer of each OUT port
  const NO_BOOTSTRAP: Set[int]                // B1: the components that start empty
  const FROM_PROVIDER: Set[int]               // B3: the components that start from a bootstrap provider
  const WINDOW: int                           // C5: the ticks a join waits for a sender that lags
  const CHANGES: int -> int                   // how many changes the outside gives each source
  const TIME: (int, int) -> int               // the Source Time of the change (source, number)
  const AHEAD: int                            // L2: how many steps `disk` may be behind the graph
  const REACTIONS: Set[int]                   // L3: the components that are given a record only when `disk` has it
  const AUTO_START: Set[int]                  // the components that are to run when they are added
  const USES: Set[int]                        // the components that are built with the resource
  const RETRY_LIMIT: int
  const WAYS: Set[str]                        // P5: how a change can stop components: "Drain" (drain-then-stop), "Abort" (stop)
  const MAX_REQUESTS: int
  const MAX_FAULTS: int
  // The requests for a component that the user makes: "start", "stop",
  // "pause", "restart", "replace", "remove", "retry", "resource" and
  // "shutdown". Two more words are for a change that removes components:
  // "removeTogether" (one change removes two or more) and "removeASender" (one
  // that another component takes input from). An addition is always possible,
  // apart from the time in which a component after it works for a removal.
  const REQUESTS: Set[str]
  const OFF_AT_FIRST: Set[int]                // G3: the components whose switch the user has off at first
  const COMMANDS: Set[str]                    // F2: the commands for the switch: "start", "stop", "drain"
  const MAX_COMMANDS: int
  const MAX_CRASHES: int                      // LG4

  import component_state(
    N = N, INPUTS = CONNECTIONS.map(k => (k._1, k._3)), MISFITS = Set(), USES = USES, AUTO_START = AUTO_START,
    RETRY_LIMIT = RETRY_LIMIT, WAYS = WAYS, MAX_REQUESTS = MAX_REQUESTS, MAX_FAULTS = MAX_FAULTS
  ) as L from "./component_state"

  // In `lcg` the switch of every component is off at first, and `lcg` has no
  // command, no failure and no start by a person of its own here: this model
  // drives them. The crash of `lcg` is the crash of this model.
  import lcg(
    N = N, CONNECTIONS = CONNECTIONS, SIZE = SIZE, NO_BOOTSTRAP = NO_BOOTSTRAP, FROM_PROVIDER = FROM_PROVIDER,
    WINDOW = WINDOW, READ_AHEAD = 1, CHANGES = CHANGES, TIME = TIME, SKIPS = Set(),
    OFF_AT_FIRST = 0.to(N - 1), TARGETS = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 0,
    MAX_RESTARTS = MAX_CRASHES, GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0,
    AHEAD = AHEAD, REACTIONS = REACTIONS
  ) as F from "./lcg"

  // ------------------------------------------------------------------
  // What joins the two models
  // ------------------------------------------------------------------

  type Joint = {
    // G3, LG5: the switch as the user set it. `F::w.flow` is its effect:
    // "On" only while the component is Running too.
    on: Set[int],
    // The components whose object the flow has taken note of.
    live: Set[int],
    // LG2, LG3: the epoch with which the component began, since it was
    // added. Zero: the graph keeps nothing for it.
    born: int -> int,
    // LG6: the components that the graph has failed because they are in
    // error (S3), until the error ends, the object of the component is gone
    // or the process crashes.
    errors: Set[int],
    // For the checks only: the components whose last command was a stop, the
    // components that took their place while a sender had no object (G10),
    // the components that got a new object and went on, how often the graph
    // erased the data of a component, and the commands and crashes so far.
    stopped: Set[int],
    early: Set[int],
    wentOn: Set[int],
    erasures: int,
    commands: int,
    crashes: int,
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

  // LG1: what the flow has to do for a component after a step of its state,
  // as in `graph_flow`.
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
  // The component has a position, has lost one, or is in error.
  def holdsAPlace(c: int): bool =
    F::inputsOf(c).exists(k => F::w.placed.contains(k) or F::w.lost.contains(k) or F::w.off.contains(k))
  // LG2: the graph has the beginning of the component, so a new object of
  // it goes on. After a crash the graph is as `disk` has it.
  def keeps(c: int): bool = g.born.get(c) != 0 and F::w.epoch.get(c) >= g.born.get(c)
  // The object of the component is gone, the component has a new object, or
  // the component has left the graph and the graph still keeps data for it.
  def objectEvent(c: int): str =
    if (g.live.contains(c) and not(comp(c).object)) "gone"
    else if (not(g.live.contains(c)) and comp(c).object) "new"
    else if (comp(c).state == L::NotInGraph and (g.born.get(c) != 0 or holdsAPlace(c))) "erased"
    else ""
  // LG6: a component is Running and in error. The graph fails it. When the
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

  // A command of this model is not one of the commands that `lcg` counts.
  pure def notCounted(x: F::World, y: F::World): F::World = { ...y, used: x.used }
  // LG3, LG6: the component has no position any more, and is not in error
  // any more.
  pure def released(x: F::World, c: int): F::World = {
    val y = F::givenBack(x, c)
    { ...y, placed: y.placed.exclude(F::inputsOf(c)), lost: y.lost.exclude(F::inputsOf(c)),
      off: y.off.exclude(F::inputsOf(c)) }
  }
  // LG3, LG4: the component begins again, as in a complete restart (B6, B7,
  // A6).
  pure def begunAgain(x: F::World, c: int): F::World = {
    val y = F::restarted(x, c)
    { ...y, phase: y.phase.set(c, if (F::isSource(c)) "Ready" else "New") }
  }
  // G10, as in `graph_flow`: a component that does not load from its inputs
  // waits for the object of each of its senders before it takes its place on
  // any of them. After a crash no component has an object (LG4).
  def withoutAnObject(c: int): Set[int] = F::sendersOf(c).filter(d => not(g.live.contains(d)))
  def waitsForAnObject(c: int): bool = not(F::fromInputs(c)) and withoutAnObject(c) != Set()
  // A15, G10: a reaction takes its place on a sender only when `disk` has the
  // starting data of that one. So while the sender waits for an object before it
  // can finish its load, the reaction waits too.
  def waitsForALoad(c: int): bool = REACTIONS.contains(c) and
    F::sendersOf(c).exists(d => F::w.phase.get(d) == "Loading" and waitsForAnObject(d))
  // P5: a component does not restart completely (B6) while one after it works
  // for a removal. Its output would begin again, and that one would lose what it
  // has still to finish (B7).
  def restartWaits(c: int): bool =
    ALL.exists(d => L::UPSTREAM.contains((c, d)) and L::worksForARemoval(L::s.components, d))
  // What can still happen by itself in the flow, `disk` aside. This is
  // `F::busy`, asked about the flow without the two steps that wait under
  // G10, as in `graph_flow`, and without those of a reaction that waits for
  // such a load.
  def without(waiting: Set[int]): F::World =
    { ...F::w, phase: ALL.mapBy(c => if (waiting.contains(c)) "Waiting" else F::w.phase.get(c)) }
  def waitToBegin: Set[int] = ALL.filter(c =>
    (waitsForAnObject(c) or waitsForALoad(c)) and (F::canBegin(F::w, c) or F::canFinishLoad(F::w, c)))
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
  // just been told to stop. (After a crash the flow has the switch as `disk` has
  // it, until it has followed the states. Then no component is started: LG4.)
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
    g' = { on: ALL.exclude(OFF_AT_FIRST), live: Set(), born: ALL.mapBy(c => 0), errors: Set(), stopped: Set(),
           early: Set(), wentOn: Set(), erasures: 0, commands: 0, crashes: 0,
           atPause: Set(), cut: CONNECTIONS.mapBy(_ => NOT_CUT), owed: Set(), owedAll: Set() },
  }

  // LG6: the graph fails a component that is in error. It calls `stop` with
  // `StopMode::Abort`, and the failure is one that the graph does not retry.
  // This is the failure of `component_state` (its action `fails`), with the
  // error of the flow as its cause, so it is none of the failures that an
  // instance counts.
  action failsForItsError(c: int): bool =
    L::s' = L::after(L::s,
      L::withComponent(c, L::stopping({ ...comp(c), failure: L::Terminal })),
      Set(L::call(c, L::StopHook, comp(c).state, L::Abort)))

  // LG1: the flow follows the state of one component. What changes the flow
  // goes onto the line of writes (A14), and so it waits for `disk` when the
  // line is full. LG2: a new object of a component that the graph keeps
  // changes nothing in the flow. LG6: in the same way the state of a
  // component follows its error, and the error ends. The flow counts each
  // error that ends (`used.starts`).
  action follow = {
    val c = F::least(behind, N)
    val a = flowEvent(c)
    val o = objectEvent(c)
    val e = errorEvent(c)
    val begins = o == "new" and not(keeps(c))
    val x0 = withWhatLeaves
    val x1 =
      if (a == "finish") notCounted(F::w, F::commanded(F::commanded(x0, c, "start"), c, "drain"))
      else if (a != "") notCounted(F::w, F::commanded(x0, c, a))
      else x0
    val x2 = if (o == "erased") released(x1, c) else if (begins) begunAgain(x1, c) else x1
    val x3 = if (e == "end") F::startedAgain(x2, c) else x2
    all {
      if (a != "" or o == "erased" or begins or e == "end") F::logged(F::after(F::w, x3), F::notes)
      else F::inMemory(x0, F::notes),
      g' = { ...noted,
        atPause: if (isAtPause(c)) g.atPause.union(Set(c)) else g.atPause.exclude(Set(c)),
        live: if (o == "gone") g.live.exclude(Set(c)) else if (o == "new") g.live.union(Set(c)) else g.live,
        born: if (o == "erased") g.born.set(c, 0) else if (begins) g.born.set(c, F::w.epoch.get(c) + 1) else g.born,
        errors: if (e == "fail") g.errors.union(Set(c))
                else if (e == "end" or o == "erased" or o == "gone") g.errors.exclude(Set(c))
                else g.errors,
        wentOn: if (o == "new" and not(begins)) g.wentOn.union(Set(c)) else g.wentOn,
        erasures: if (o == "erased") g.erasures + 1 else g.erasures,
        cut: cutAfter(c, a, o, e) },
      if (e == "fail") failsForItsError(c) else L::s' = L::s,
    }
  }

  // For the checks only: `cut` after the flow has followed the component `c`,
  // for which it did `a`, and whose object and error changed as `o` and `e` say.
  def cutAfter(c: int, a: str, o: str, e: str): F::Conn -> Cut = CONNECTIONS.mapBy(k =>
    if (k._3 != c) g.cut.get(k)
    else if (a == "start" or o != "" or e == "end") NOT_CUT
    else if (a != "" and aborted(c) and comp(c).aborts and F::w.placed.contains(k) and F::w.phase.get(c) == "Ready")
      { epoch: F::w.epoch.get(k._1), done: F::w.done.get(k) }
    else g.cut.get(k))

  // L1, L3: what `disk` does by itself.
  action diskStep = any { F::store, F::accept }

  // G4: `stop` returns when the component does not process any more.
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
    all { REQUESTS.contains("retry"), any { L::requestCreateAgain, L::requestCleanupAgain } },
    all { REQUESTS.contains("resource"), any { L::requestRemoveResource, L::requestAddResource } },
    all { REQUESTS.contains("shutdown"), L::requestShutdown },
  }

  // For the checks: a component that takes its place on a sender that has no
  // object is noted.
  def notedEarly(c: int): Joint =
    if (F::sendersOf(c).exists(d => not(comp(d).object))) { ...noted, early: g.early.union(Set(c)) } else noted
  // G10: the steps `begin` and `finishLoad` of `lcg`, for a component that
  // does not wait for the object of a sender.
  action begin = {
    nondet c = ALL.oneOf()
    all {
      not(waitsForAnObject(c)), F::canBegin(F::w, c), F::mayTakeItsPlace(c),
      F::logged(F::after(F::w, F::begun(F::w, c)), F::noting("early", F::aheadOfDisk(c))),
      g' = notedEarly(c),
    }
  }
  action finishLoad = {
    nondet c = ALL.oneOf()
    all {
      not(waitsForAnObject(c)), F::canFinishLoad(F::w, c), not(FROM_PROVIDER.contains(c)) or F::mayTakeItsPlace(c),
      F::logged(F::after(F::w, F::loaded(F::w, c)),
        F::noting("early", FROM_PROVIDER.contains(c) and F::aheadOfDisk(c))),
      g' = notedEarly(c),
    }
  }

  // P5: the step `restart` of `lcg`, for a component that does not wait.
  action restart = {
    nondet c = ALL.oneOf()
    all { not(restartWaits(c)), F::canRestart(F::w, c), F::logged(F::after(F::w, F::restarted(F::w, c)), F::notes) }
  }

  // The steps of the data: those of `lcg`, without its commands, its
  // failures, its crash, its start by a person and its changes of a size.
  // Two of them wait under G10.
  action dataStep = any {
    all {
      any {
        F::create, F::take, F::process, F::hold, F::openStreams, restart,
        F::finishDrain, F::tick, diskStep,
      },
      g' = noted,
    },
    begin,
    finishLoad,
  }

  // G3, F2, LG5: a command sets the switch of a component of the graph, in
  // any state. It has its effect now only when the component is Running,
  // and that effect goes onto the line of writes.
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
        stopped: if (what == "stop") g.stopped.union(Set(c)) else g.stopped.exclude(Set(c)),
        cut: if (what == "start" and runs(c)) cutAfter(c, "start", "", "") else g.cut,
        commands: g.commands + 1 },
      if (runs(c)) F::logged(F::after(F::w, notCounted(F::w, F::commanded(F::w, c, what))), F::notes)
      else F::inMemory(F::w, F::notes),
      L::s' = L::s,
    }
  }

  // LG4: the states after a crash. Every node of the graph is Pending and
  // has no object. It keeps whether it is to run, its saved state, and a
  // removal that was asked for. The crash is not a transition of a
  // component, so the monitor of the last step shows none.
  def statesAfterACrash: L::State = {
    val m = ALL.mapBy(c => {
      val x = comp(c)
      if (x.state == L::NotInGraph) x
      else { ...L::NO_COMPONENT, state: L::Pending, toRun: x.toRun, built: x.built, saved: x.saved,
             retire: if (x.retire == L::Removal or x.reason == L::Removal) L::Removal else L::NoRetirement }
    })
    val y = L::after(L::s, m, Set())
    { ...y, before: ALL.mapBy(c => y.components.get(c).state), calls: Set() }
  }

  // LG4: the process ends at any moment, and starts again. The steps on the
  // line of writes are gone (L4). LG5: the switches stay as the user set
  // them. LG6: no failure on record outlives the crash.
  action crash = all {
    g.crashes < MAX_CRASHES,
    not(L::s.shutdown),
    not(L::s.resourceLeaving),
    F::crash,
    L::s' = statesAfterACrash,
    g' = { ...g, live: Set(), errors: Set(), crashes: g.crashes + 1, atPause: Set(), cut: CONNECTIONS.mapBy(_ => NOT_CUT),
           owed: Set(), owedAll: Set() },
  }

  action step = any {
    crash,
    if (not(inStep)) any { follow, all { diskStep, L::s' = L::s, g' = g } }
    else any {
      all { any { stateStep, request }, F::inMemory(F::w, F::notes), g' = noted },
      all { dataStep, L::s' = L::s },
      command,
    },
  }

  // ------------------------------------------------------------------
  // The checks. Each names the rules that it tests.
  // ------------------------------------------------------------------

  // [LG1] The flow is as the states say. The switch of the flow is on
  // exactly in a component that is Running and that the user has on. A
  // drain runs only in a component that is Running, or whose `stop` has not
  // returned.
  val dataFlowsOnlyThroughARunningComponent = inStep implies ALL.forall(c => and {
    (flow(c) == "On") == (runs(c) and g.on.contains(c)),
    flow(c) == "Draining" implies (runs(c) or comp(c).state == L::Stopping),
  })

  // [F2] A stop has its effect at once, also while a drain runs. A component
  // that is Running and whose last command was a stop has its switch
  // off, also after a crash.
  val aComponentThatTheUserStoppedIsOff = g.stopped.forall(c => runs(c) implies flow(c) == "Off")

  // [LG1] Every rule of the flow that is a rule of both graphs holds, with
  // the states of `component_state` in the place of the commands and the
  // failures of `lcg`.
  val theRulesOfTheFlowHold = F::theSharedRulesHold

  // [LG1, LG4] The rules of the logged graph hold while the graph changes,
  // and after a crash: the line of writes holds every step in order, `disk`
  // is never more than AHEAD steps behind, a change is answered "accepted"
  // only when `disk` has it, a reaction is given only what `disk` has, a
  // reader loses its place only for a record that `disk` has, and a crash
  // takes back no accepted change.
  val theRulesOfTheLogHold = and {
    F::theLineOfWritesHoldsEveryStepInOrder, F::diskIsNeverMoreThanAheadStepsBehind,
    F::aChangeIsAcceptedOnlyWhenDiskHasIt, F::aReactionIsGivenOnlyWhatDiskHas,
    F::aReaderLosesItsPlaceOnlyForWhatDiskHas, F::noAcceptedChangeIsTakenBack,
  }

  // [LG1, LG4] Every property of `component_state` holds while data flows,
  // and after a crash.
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

  // The states change only by a step of `component_state`, by a crash, or
  // by the failure of a component that is in error.
  action theStatesAfterACrash = L::s' = statesAfterACrash
  action anErrorFailsAComponent = {
    val c = F::least(behind, N)
    all { not(inStep), errorEvent(c) == "fail", failsForItsError(c) }
  }
  // [LG1, LG4, LG6] Each step of a state is a step of `component_state`, a
  // crash, or the failure of a component that is in error.
  temporal onlyStepsOfTheStatesOrACrash =
    always(any { L::step, theStatesAfterACrash, anErrorFailsAComponent }.orKeep(L::s))

  // [LG1, A14] A component without an object processes nothing and has read
  // nothing that it did not process.
  val aComponentWithoutAnObjectHasReadNothing = inStep implies ALL.forall(c => comp(c).object or and {
    flow(c) == "Off",
    F::w.inside.get(c) == [],
  })

  // [LG3, LG6] A component that is not in the graph has no position, and no
  // sender keeps a record for it. It is not in error.
  val aComponentThatLeftTheGraphHoldsNoPlace = inStep implies ALL.forall(c => comp(c).state != L::NotInGraph or and {
    flow(c) == "Off",
    not(holdsAPlace(c)),
    F::w.inside.get(c) == [],
    not(g.errors.contains(c)),
  })

  // [LG2, LG4] A new object goes on. While the graph has erased the data of
  // no component, the graph makes no component begin a second time: not for
  // a new object, not after a failure, and not after a crash. A component
  // that lost its place by a push is in error, and restarts completely when
  // the user starts it: that is the rule of the flow (S3, B6), and it is no
  // new beginning that the graph makes.
  val aNewObjectGoesOn = g.erasures == 0 implies ALL.forall(c => g.born.get(c) <= 1)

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

  // [G5, P5] A sender that is removed with drain-then-stop finishes its work
  // first, and what it sends until then reaches its reader, as in
  // `graph_flow`. That holds also for a reader of a second sender that leaves
  // too. A second sender that stays and has ceased by itself, or that has still
  // to load, still holds the reader. A crash ends that work (LG4). (This is stated
  // where nothing else stops a reader.)
  val aReaderGetsAllThatARemovedSenderSent = (inStep and g.crashes == 0) implies CONNECTIONS.forall(k =>
    and {
      comp(k._1).state == L::NotInGraph, comp(k._3).state == L::Blocked, F::w.placed.contains(k),
      F::sendersOf(k._3).forall(s => isLeavingOrGone(s) or F::w.since.get(s) == -1),
    } implies F::w.done.get(k) == F::end(F::w, (k._1, k._2)))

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

  // [LG6, S3] A component that the graph has failed for its error is in
  // error until a start request has made it Running again. While it is
  // Failed, the list of what needs fixing names it, unless it is being
  // removed: then it does not run again (P13).
  val aComponentThatFailedForItsErrorIsNamed = g.errors.forall(c => and {
    F::inError(F::w, c),
    (comp(c).state == L::Failed and comp(c).retire != L::Removal) implies L::needsFixing.exists(k => k.root == c),
  })

  // [LG6, S3, S5] The graph never starts a component that is in error again
  // by itself: not after a failure and not after a crash. An error ends
  // with a start only after a request of the user: the flow has counted no
  // more such starts than the user has made requests.
  val onlyARequestOfTheUserEndsAnError = F::w.used.starts <= L::s.requests

  // [LG4] After a crash a component whose beginning `disk` did not have
  // begins again: the flow has the beginning of every component whose
  // object it has taken note of.
  val theFlowHasTheBeginningOfEachObject = ALL.forall(c =>
    g.live.contains(c) implies (g.born.get(c) != 0 and F::w.epoch.get(c) >= g.born.get(c)))

  // [LG1, G4] `stop` returns only after the drain: a component that left
  // Stopping in the last step of a state does not drain any more.
  val stopReturnsOnlyAfterTheDrain = ALL.forall(c =>
    (L::s.before.get(c) == L::Stopping and comp(c).state != L::Stopping) implies flow(c) != "Draining")

  // Nothing more can happen in the flow by itself, and `disk` has all.
  def diskHasAll: bool = F::line == [] and F::allAccepted(F::disk, F::accepted)
  def flowIsBusy: bool = busyFlow or not(diskHasAll)

  // [G7, L1, L3, L4] The flow never stops by itself. Whenever nothing more
  // can happen in the flow by itself, `disk` has every step, no drain is
  // still running, and each component has processed everything or has, at
  // or before it, a component whose flow is not on.
  val theFlowNeverStopsByItself =
    not(inStep) or flowIsBusy or (F::workIsDone(F::w) and F::allAccepted(F::w, F::accepted))

  // Nothing more can happen by itself, in the states or in the flow.
  def atRest: bool = inStep and not(flowIsBusy) and L::graphStatus == L::Settled and not(L::s.shutdown)
  // `d` does not process, and the graph says so: the user has its switch
  // off, or it is not Running and `component_state` lists a cause for it.
  def hasANamedCause(d: int): bool = or {
    runs(d) and not(g.on.contains(d)),
    not(runs(d)) and comp(d).state != L::NotInGraph and L::causesOf(d) != Set(),
  }

  // [G7, LG4] The graph names why. When nothing more can happen by itself,
  // each component has processed everything, or a component at or before it
  // has a cause that the graph names. This holds after a crash too.
  val everyWaitHasACauseThatTheGraphNames = atRest implies ALL.forall(c => or {
    comp(c).state == L::NotInGraph,
    F::upToDate(F::w, c),
    F::above(c).exists(d => hasANamedCause(d)),
  })

  // [G10] A component that does not load from its inputs takes its place on
  // them only when each of its senders has an object, also after a crash. A
  // component that loads from its inputs could never take it before: each
  // sender must run to give its state (B2, A7).
  val aPlaceIsTakenOnlyWhenEachSenderHasAnObject = g.early == Set() and ALL.forall(c =>
    (F::fromInputs(c) and F::w.phase.get(c) == "Loading") implies withoutAnObject(c) == Set())

  // [G10, LG4] The first object of a component restarts no reader: before
  // the component has begun, no reader has a place on it. This holds in the
  // graph as `disk` has it too, so a crash brings no such place back.
  val theFirstObjectOfASenderRestartsNoReader = CONNECTIONS.forall(k => and {
    F::w.epoch.get(k._1) >= 1 or (not(F::w.placed.contains(k)) and not(F::w.lost.contains(k))),
    F::disk.epoch.get(k._1) >= 1 or (not(F::disk.placed.contains(k)) and not(F::disk.lost.contains(k))),
  })

  // The component is Running with its switch on, and waits under G10.
  def waitsToBegin(c: int): bool = and {
    runs(c), flow(c) == "On", F::w.phase.get(c) != "Ready", not(F::inError(F::w, c)), waitsForAnObject(c) }

  // [G7, G10] The graph names the cause of a wait for an object. When nothing
  // more can happen by itself and a component waits for the object of a
  // sender, each sender without an object has a cause that the graph names.
  val aWaitForAnObjectHasThatSenderAsItsCause = atRest implies ALL.forall(c =>
    waitsToBegin(c) implies withoutAnObject(c).forall(d => hasANamedCause(d)))

  // [S1, G10] The notice goes on down the graph, also while a component waits
  // for the object of a sender. The check of `lcg` with this name says
  // nothing about such a moment: there a component that can begin is busy.
  val theNoticeGoesOnAlsoDuringAWaitForAnObject =
    not(inStep) or busyFlow or ALL.forall(r => F::w.since.get(r) != -1 or F::inputsOf(r).forall(k =>
      F::w.since.get(k._1) == -1 or F::isOver(F::w, k._1)))

  def allRun: bool = ALL.forall(c => runs(c))
  def allDone: bool = ALL.forall(c => F::upToDate(F::w, c))

  // [G8, LG4] The graph gets its data. Whenever every component is Running
  // with its switch on, nothing needs fixing and nothing more can happen,
  // every component has processed everything.
  val theGraphGetsItsData = (atRest and allRun and L::needsFixing == Set() and g.on == ALL) implies allDone

  // [G4, A12, L2] No drain is stuck. Whenever no step of the data can be
  // taken and `disk` has all, no `stop` still waits for its drain.
  val noDrainIsStuck = (inStep and not(canStep) and diskHasAll) implies
    ALL.forall(c => not(comp(c).state == L::Stopping and not(comp(c).stalled) and flow(c) != "Off"))

  // Every check that must hold in every state, together.
  val allTheRulesHold = and {
    dataFlowsOnlyThroughARunningComponent, theRulesOfTheFlowHold, theRulesOfTheLogHold, theRulesOfTheStatesHold,
    aComponentWithoutAnObjectHasReadNothing, aComponentThatLeftTheGraphHoldsNoPlace, aNewObjectGoesOn,
    theFlowNeverStopsByItself, everyWaitHasACauseThatTheGraphNames, theGraphGetsItsData, noDrainIsStuck,
    stopReturnsOnlyAfterTheDrain, theFlowHasTheBeginningOfEachObject,
    aComponentThatStopsAtOnceProcessesNothingMore, aComponentThatStopsAtOnceKeepsItsPlace,
    nothingIsTakenFromASenderThatIsGivenUp, aReaderFinishesTheOutputOfEachRemovedSender, aPausedComponentHoldsItsReaders,
    aRemovedComponentFinishesWhatWaitsForIt,
    aComponentThatFailedForItsErrorIsNamed, onlyARequestOfTheUserEndsAnError, aComponentThatTheUserStoppedIsOff,
    aPlaceIsTakenOnlyWhenEachSenderHasAnObject, theFirstObjectOfASenderRestartsNoReader,
    aWaitForAnObjectHasThatSenderAsItsCause, theNoticeGoesOnAlsoDuringAWaitForAnObject,
  }

  // ------------------------------------------------------------------
  // Things finish. Each check here is about a whole run. It holds for
  // every run in which no step that the graph, a component or `disk` can
  // take by itself stays untaken for ever. A request, a command, a failure
  // and a crash are not such steps.
  // ------------------------------------------------------------------

  action ownStep =
    if (not(inStep)) any { follow, all { diskStep, L::s' = L::s, g' = g } }
    else any {
      all {
        any {
          L::create, L::createAgain, L::autoStart, L::retryStart, L::beginDispose, L::eraseCompletes, L::releaseResource,
          L::creationReturns, L::creationCleanupReturns, L::startReturns, L::ranWithoutFailure, L::pauseReturns,
          stopReturnsAfterTheDrain, L::disposeReturns,
        },
        F::inMemory(F::w, F::notes), g' = noted,
      },
      all { dataStep, L::s' = L::s },
    }

  def quiet: bool = inStep and not(flowIsBusy) and not(L::changing)
  def paused: bool = ALL.exists(c => comp(c).state == L::Quiesced)

  // [G4, L2] Every stop returns, also while `disk` is behind: a component
  // leaves Stopping, unless its `stop` failed more often than the graph
  // tries it again.
  temporal everyStopReturns = weakFair(ownStep, (L::s, F::w, F::disk, F::line, F::accepted, F::notes, g)) implies
    ALL.forall(c => always(comp(c).state == L::Stopping implies
      eventually(comp(c).state != L::Stopping or comp(c).stalled)))

  // [G7, LG4] The graph comes to rest, after a crash too: nothing is in
  // progress in the states or in the flow and `disk` has all, or a
  // component is paused and waits for a request.
  temporal theGraphComesToRest = weakFair(ownStep, (L::s, F::w, F::disk, F::line, F::accepted, F::notes, g)) implies
    always(eventually(quiet or paused))

  // Witness: the same without the steps that are taken by themselves.
  temporal theGraphComesToRestWithNoStepTaken = always(eventually(quiet or paused))

  // [G2, S2, LG4] Every wait ends once its cause is fixed, after a crash
  // too. In a run in which, from some moment on, every component is Running
  // with its switch on, in the end every component has processed
  // everything, `disk` has it, and every change is answered "accepted".
  temporal aWaitEndsWhenItsCauseIsFixed = weakFair(ownStep, (L::s, F::w, F::disk, F::line, F::accepted, F::notes, g)) implies
    (eventually(always(allRun and g.on == ALL)) implies
      eventually(always(allDone and F::line == [] and F::allAccepted(F::w, F::accepted))))

  // ------------------------------------------------------------------
  // Witnesses. Each says that something never happens, and is expected to
  // be violated: the model can do it.
  // ------------------------------------------------------------------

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
  // G5, P5. The `stop` of a component that is removed has failed for good, and
  // it has not processed a record that waited for it.
  val noSenderIsGivenUpWithARecordToProcess =
    not(inStep and CONNECTIONS.exists(k => and {
      isGivenUp(k._3), F::w.placed.contains(k), F::w.done.get(k) < F::end(F::w, (k._1, k._2)) }))
  // LG4, P5. The process ends while a component that is removed has a record to
  // process. It is not built again, so nobody processes that record, whatever
  // the way of the change was: the way does not outlive the crash.
  val noCrashEndsTheWorkOfARemovedComponent =
    not(inStep and g.crashes > 0 and CONNECTIONS.exists(k => and {
      comp(k._3).retire == L::Removal, comp(k._3).state == L::Pending, F::w.placed.contains(k),
      F::w.done.get(k) < F::end(F::w, (k._1, k._2)) }))
  // G4. A change that says stop restarts a component that had not processed
  // everything. It runs again, and goes on with the record that it had not
  // processed.
  val noRestartGoesOnWhereItStopped =
    not(CONNECTIONS.exists(k => and {
      runs(k._3), L::s.before.get(k._3) == L::Starting, not(inStep), g.cut.get(k).epoch == F::w.epoch.get(k._1),
      F::w.done.get(k) < F::end(F::w, (k._1, k._2)) }))
  // The whole work is done with every component Running, and `disk` has it.
  val noWorkIsDone = not(inStep and allRun and allDone and F::line == [])
  // LG4. The same after a crash.
  val noWorkIsDoneAfterACrash = not(inStep and g.crashes >= 1 and allRun and allDone and F::line == [])
  // LG4, L4. A crash takes a step back: a step that `disk` did not have.
  val noCrashTakesAStepBack = not(F::notes.contains("undone"))
  // LG4. A component whose beginning `disk` did not have begins again after
  // the crash, and the work is done.
  val noComponentBeginsAgainAfterACrash =
    not(inStep and F::notes.contains("undone") and g.wentOn == Set() and g.crashes >= 1 and allRun and allDone and F::line == [])
  // B6, S3, LG6. A reader loses its place when its sender goes on past its
  // buffer. The graph fails it, and it restarts completely when the user
  // starts it, though the graph erased nothing.
  val noCompleteRestartWithoutAnErasure = not(g.erasures == 0 and ALL.exists(c => F::w.epoch.get(c) > 1))
  // LG6. A component is Failed because a sender took its place.
  val noComponentFailsForItsError = g.errors == Set()
  // LG6, LG4. After a crash the graph fails a component for its error.
  val noComponentFailsForItsErrorAfterACrash = not(g.errors != Set() and g.crashes >= 1)
  // LG6. A start request of the user ends the error of a component.
  val noStartRequestEndsAnError = F::w.used.starts == 0
  // L6 of `lcg`. A component waits for `disk` before a push that would drop
  // a record that `disk` does not have.
  val noPushWaitsForDisk = F::noPushWaitsForDisk
  // LG2. A component gets a new object and goes on, and the work is done.
  val noNewObjectGoesOn = not(inStep and g.wentOn != Set() and allRun and allDone and F::line == [])
  // LG2. The same with no crash: the new object comes from a request.
  val noReplacedObjectGoesOn =
    not(inStep and g.wentOn != Set() and g.crashes == 0 and allRun and allDone and F::line == [])
  // LG3. A component is removed and added again, begins again, and the
  // work is done.
  val noComponentBeginsAgainAfterARemoval =
    not(inStep and ALL.exists(c => F::w.epoch.get(c) >= 2) and allRun and allDone and F::line == [])
  // LG1, L2. A change of the flow that follows a state waits for `disk`.
  val noFollowingWaitsForDisk = not(not(inStep) and AHEAD > 0 and F::line.length() == AHEAD)
  // G4, L2. A drain goes on while `disk` is behind.
  val noDrainWhileDiskIsBehind = not(ALL.exists(c => flow(c) == "Draining") and F::line != [])
  // F2. A stop ends a drain: a component is Running and stopped, and it has not
  // processed a record that was logged before the drain was asked for.
  val noStopEndsADrain = not(ALL.exists(c => g.stopped.contains(c) and runs(c) and F::inputsOf(c).exists(k =>
    if (F::w.placed.contains(k) and F::w.done.get(k) < F::end(F::w, F::portOf(k)))
      F::recordOf(F::w, k, F::w.done.get(k) + 1).at < F::w.drainAt.get(c)
    else false)))
  // G2, S1. A reader is Running with its switch on and waits for a sender
  // that does not run.
  val noReaderWaitsForASender =
    not(inStep and ALL.exists(r => runs(r) and flow(r) == "On" and F::w.mode.get(r) == "Held"))
  // G10. A component is Running and waits for the object of a sender.
  val noReaderWaitsForTheObjectOfASender = not(inStep and ALL.exists(c => waitsToBegin(c)))
  // G10, A15. A reaction waits for the load of its sender, and that one waits for
  // the object of its own sender. Nothing more can happen by itself.
  val noReactionWaitsForALoad = not(atRest and ALL.exists(c => waitsForALoad(c)))
  // G10, LG4. The same after a crash.
  val noReaderWaitsForTheObjectOfASenderAfterACrash =
    not(inStep and g.crashes >= 1 and ALL.exists(c => waitsToBegin(c)))
  // G10. A wait for an object ends. The last step of a state gave a sender
  // its first object. Its reader was Running before that step, so it waited,
  // and now it has its place.
  val noWaitForAnObjectEnds =
    not(inStep and g.crashes == 0 and CONNECTIONS.exists(k => and {
      not(F::fromInputs(k._3)), runs(k._3), F::w.placed.contains(k), F::w.epoch.get(k._1) == 1,
      L::s.before.get(k._1) == L::Creating, comp(k._1).object }))
  // The work is done after a stop and a start.
  val noWorkIsDoneAfterAStopAndAStart = not(inStep and L::s.requests >= 2 and allRun and allDone and F::line == [])
  // The work is done after a failure.
  val noWorkIsDoneAfterAFailure = not(inStep and L::s.faults >= 1 and allRun and allDone and F::line == [])
}

// `orders` (0), a source, and `email` (1), a reaction that reads it. `disk`
// may be one step behind. The components are added, and the process can
// crash once at any moment.
// check: graph_flow_logged_start invariant allTheRulesHold holds
// check: graph_flow_logged_start temporal onlyStepsOfTheStatesOrACrash holds
// check: graph_flow_logged_start temporal everyStopReturns holds
// check: graph_flow_logged_start temporal theGraphComesToRest holds
// check: graph_flow_logged_start temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_logged_start temporal theGraphComesToRestWithNoStepTaken violated -- witness: the components are added, and then no step is taken
// check: graph_flow_logged_start invariant noWorkIsDone violated -- witness
// check: graph_flow_logged_start invariant noWorkIsDoneAfterACrash violated -- witness: after the crash every component is built again and the work is done
// check: graph_flow_logged_start invariant noCrashTakesAStepBack violated -- witness
// check: graph_flow_logged_start invariant noComponentBeginsAgainAfterACrash violated -- witness: the crash comes before `disk` has the beginning of a component
// check: graph_flow_logged_start invariant noNewObjectGoesOn violated -- witness: after the crash a new object goes on from what `disk` has
// check: graph_flow_logged_start invariant noFollowingWaitsForDisk violated -- witness
module graph_flow_logged_start {
  import graph_flow_logged(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0), TIME = Map((0, 1) -> 1), AHEAD = 1, REACTIONS = Set(1),
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 0, MAX_FAULTS = 0,
    REQUESTS = Set(), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_CRASHES = 1
  ).*
}

// The same pair. The user makes up to two requests: a stop or a start. The
// process can crash once.
// check: graph_flow_logged_stop invariant allTheRulesHold holds
// check: graph_flow_logged_stop temporal onlyStepsOfTheStatesOrACrash holds
// check: graph_flow_logged_stop temporal everyStopReturns holds
// check: graph_flow_logged_stop temporal theGraphComesToRest holds
// check: graph_flow_logged_stop temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_logged_stop invariant noDrainWhileDiskIsBehind violated -- witness
// check: graph_flow_logged_stop invariant noReaderWaitsForASender violated -- witness: `orders` is stopped, and `email` stays Running and waits
// check: graph_flow_logged_stop invariant noWorkIsDoneAfterAStopAndAStart violated -- witness
// check: graph_flow_logged_stop invariant noCompleteRestartWithoutAnErasure violated -- witness: `orders` goes on past its buffer, the graph fails `email`, and `email` restarts completely when the user starts it
// check: graph_flow_logged_stop invariant noComponentFailsForItsError violated -- witness: `orders` goes on past its buffer, and the graph fails `email`
// check: graph_flow_logged_stop invariant noComponentFailsForItsErrorAfterACrash violated -- witness: after the crash the graph fails `email` for its error
// check: graph_flow_logged_stop invariant noStartRequestEndsAnError violated -- witness: `email` is Failed for its error, the user starts it, and the error ends
module graph_flow_logged_stop {
  import graph_flow_logged(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2), AHEAD = 1, REACTIONS = Set(1),
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 2, MAX_FAULTS = 0,
    REQUESTS = Set("stop", "start"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_CRASHES = 1
  ).*
}

// The same pair. The user gives up to two commands for a switch: a drain or a
// stop. So a stop can come while a drain runs. The process can crash once.
// check: graph_flow_logged_drain_stop invariant allTheRulesHold holds
// check: graph_flow_logged_drain_stop temporal onlyStepsOfTheStatesOrACrash holds
// check: graph_flow_logged_drain_stop temporal everyStopReturns holds
// check: graph_flow_logged_drain_stop temporal theGraphComesToRest holds
// check: graph_flow_logged_drain_stop temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_logged_drain_stop invariant noStopEndsADrain violated -- witness: `email` drains, the user stops it, and a record from before the drain is still to process
module graph_flow_logged_drain_stop {
  import graph_flow_logged(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2), AHEAD = 1, REACTIONS = Set(1),
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 0, MAX_FAULTS = 0,
    REQUESTS = Set(), OFF_AT_FIRST = Set(), COMMANDS = Set("drain", "stop"), MAX_COMMANDS = 2, MAX_CRASHES = 1
  ).*
}

// The same pair, and `disk` may be two steps behind. The user makes up to one
// request: a stop.
// check: graph_flow_logged_behind invariant allTheRulesHold holds
// check: graph_flow_logged_behind temporal everyStopReturns holds
// check: graph_flow_logged_behind temporal theGraphComesToRest holds
// check: graph_flow_logged_behind invariant noPushWaitsForDisk violated -- witness: `orders` waits for `disk` before its second push
// check: graph_flow_logged_behind invariant noComponentFailsForItsError violated -- witness: `email` is slow, and the graph fails it for a record that `disk` has
module graph_flow_logged_behind {
  import graph_flow_logged(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2), AHEAD = 2, REACTIONS = Set(1),
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    REQUESTS = Set("stop"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_CRASHES = 0
  ).*
}

// The same pair. The user makes one request: a new object for a component,
// or its removal. A removed component can be added again. The process can
// crash once.
// check: graph_flow_logged_replace invariant allTheRulesHold holds
// check: graph_flow_logged_replace temporal onlyStepsOfTheStatesOrACrash holds
// check: graph_flow_logged_replace temporal everyStopReturns holds
// check: graph_flow_logged_replace temporal theGraphComesToRest holds
// check: graph_flow_logged_replace temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_logged_replace invariant noReplacedObjectGoesOn violated -- witness: a component has a new object by request, goes on, and no reader loses its place
// check: graph_flow_logged_replace invariant noComponentBeginsAgainAfterARemoval violated -- witness
module graph_flow_logged_replace {
  import graph_flow_logged(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0), TIME = Map((0, 1) -> 1), AHEAD = 1, REACTIONS = Set(1),
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    REQUESTS = Set("replace", "remove"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_CRASHES = 1
  ).*
}

// The same pair with the two ways of a change (`component_state`, rule P5). The
// user makes one request for a change: a restart, a new object or a removal,
// with drain-then-stop or with stop. The process can end once.
// check: graph_flow_logged_ways invariant allTheRulesHold holds
// check: graph_flow_logged_ways temporal everyStopReturns holds
// check: graph_flow_logged_ways temporal theGraphComesToRest holds
// check: graph_flow_logged_ways invariant noRecordIsLostWithASenderThatStopsAtOnce violated -- witness: `orders` is removed with stop, and a change that `big-orders` had not processed is lost
// check: graph_flow_logged_ways invariant noComponentLeavesWithARecordToProcess violated -- witness: `big-orders` is removed with stop, and does not process the change that waits for it
// check: graph_flow_logged_ways invariant noRestartGoesOnWhereItStopped violated -- witness: `big-orders` is restarted with stop, and runs again with that change still to come
// check: graph_flow_logged_ways invariant noCrashEndsTheWorkOfARemovedComponent violated -- witness: the process ends while `big-orders`, which is removed, has a change to process, and nobody processes it after that
// check: graph_flow_logged_ways invariant noReplacedObjectGoesOn violated -- witness: a component has a new object by request, goes on, and no reader loses its place
module graph_flow_logged_ways {
  import graph_flow_logged(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0), TIME = Map((0, 1) -> 1), AHEAD = 1, REACTIONS = Set(1),
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain", "Abort"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    REQUESTS = Set("replace", "remove", "restart"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_CRASHES = 1
  ).*
}

// The same pair. The user removes one component with drain-then-stop, and one
// failure happens. The graph does not try a failed `stop` again here, so a
// `stop` that fails has failed for good: nothing more is taken from the
// component (G5). The process does not end.
// check: graph_flow_logged_remove_failure invariant allTheRulesHold holds
// check: graph_flow_logged_remove_failure temporal everyStopReturns holds
// check: graph_flow_logged_remove_failure temporal theGraphComesToRest holds
// check: graph_flow_logged_remove_failure invariant noSenderIsGivenUpWithARecordToProcess violated -- witness: the `stop` of `big-orders` fails for good while a change waits for it
module graph_flow_logged_remove_failure {
  import graph_flow_logged(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0), TIME = Map((0, 1) -> 1), AHEAD = 1, REACTIONS = Set(1),
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 1,
    REQUESTS = Set("remove"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_CRASHES = 0
  ).*
}

// A short cut: `orders` (0) -> `big-orders` (1) -> `joined` (2), a reaction, and
// `orders` -> `joined`. One change removes two or three of them. The process can
// end once.
// check: graph_flow_logged_short_cut invariant allTheRulesHold holds
// check: graph_flow_logged_short_cut invariant aReaderGetsAllThatARemovedSenderSent holds
// check: graph_flow_logged_short_cut invariant noReaderGoesOnAfterOneOfItsSenders violated -- witness: `orders` has ceased, and `joined` takes what `big-orders` sent after that
module graph_flow_logged_short_cut {
  import graph_flow_logged(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2), (0, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(),
    WINDOW = 0, CHANGES = Map(0 -> 1, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1), AHEAD = 1, REACTIONS = Set(2),
    AUTO_START = Set(0, 1, 2), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    REQUESTS = Set("removeTogether"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_CRASHES = 1
  ).*
}

// The same pair. A creation, a hook or a started component can fail once,
// and the graph tries again once. The process can crash once.
// check: graph_flow_logged_failure invariant allTheRulesHold holds
// check: graph_flow_logged_failure temporal onlyStepsOfTheStatesOrACrash holds
// check: graph_flow_logged_failure temporal everyStopReturns holds
// check: graph_flow_logged_failure temporal theGraphComesToRest holds
// check: graph_flow_logged_failure temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_logged_failure invariant noWorkIsDoneAfterAFailure violated -- witness
module graph_flow_logged_failure {
  import graph_flow_logged(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0), TIME = Map((0, 1) -> 1), AHEAD = 1, REACTIONS = Set(1),
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 0, MAX_FAULTS = 1,
    REQUESTS = Set(), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_CRASHES = 1
  ).*
}

// The chain `orders` (0) -> `big-orders` (1) -> `email` (2), a reaction.
// The components are added, and the process can crash once.
// check: graph_flow_logged_chain invariant allTheRulesHold holds
// check: graph_flow_logged_chain temporal everyStopReturns holds
// check: graph_flow_logged_chain temporal theGraphComesToRest holds
// check: graph_flow_logged_chain temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_logged_chain invariant noWorkIsDoneAfterACrash violated -- witness
module graph_flow_logged_chain {
  import graph_flow_logged(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(),
    WINDOW = 0, CHANGES = Map(0 -> 1, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1), AHEAD = 1, REACTIONS = Set(2),
    AUTO_START = Set(0, 1, 2), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 0, MAX_FAULTS = 0,
    REQUESTS = Set(), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_CRASHES = 1
  ).*
}

// `orders` (0) is read by `audit` (1), which starts empty (B1), and by
// `email` (2), a reaction that starts from a bootstrap provider (B3). `disk`
// may be one step behind. The components are added, and the process can
// crash once at any moment: also while a reader waits for the object of
// `orders`, and before `disk` has the beginning of `orders`.
// check: graph_flow_logged_empty_readers invariant allTheRulesHold holds
// check: graph_flow_logged_empty_readers temporal everyStopReturns holds
// check: graph_flow_logged_empty_readers temporal theGraphComesToRest holds
// check: graph_flow_logged_empty_readers temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_logged_empty_readers invariant noReaderWaitsForTheObjectOfASender violated -- witness: `audit` is Running before `orders` has an object, and reads nothing
// check: graph_flow_logged_empty_readers invariant noReaderWaitsForTheObjectOfASenderAfterACrash violated -- witness: after the crash `audit` waits until `orders` is built again
// check: graph_flow_logged_empty_readers invariant noWaitForAnObjectEnds violated -- witness: `orders` gets its first object, and `audit` takes its place
// check: graph_flow_logged_empty_readers invariant noWorkIsDoneAfterACrash violated -- witness
module graph_flow_logged_empty_readers {
  import graph_flow_logged(
    N = 3, CONNECTIONS = Set((0, 0, 1), (0, 0, 2)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(1), FROM_PROVIDER = Set(2), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1), AHEAD = 1, REACTIONS = Set(2),
    AUTO_START = Set(0, 1, 2), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 0, MAX_FAULTS = 0,
    REQUESTS = Set(), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_CRASHES = 1
  ).*
}

// The chain `orders` (0) -> `big-orders` (1) -> `email` (2). `big-orders` starts
// from a bootstrap provider (B3), and `email` is a reaction that starts empty
// (B1). The creation of `orders` can fail, and the user can retry it. Until then
// `big-orders` cannot finish its load (G10), and `email` waits for that load,
// because `disk` does not have it (A15).
// check: graph_flow_logged_load_waits invariant allTheRulesHold holds
// check: graph_flow_logged_load_waits temporal theGraphComesToRest holds
// check: graph_flow_logged_load_waits temporal aWaitEndsWhenItsCauseIsFixed holds
// check: graph_flow_logged_load_waits invariant noReactionWaitsForALoad violated -- witness: `orders` could not be built, `big-orders` loads, and `email` waits
module graph_flow_logged_load_waits {
  import graph_flow_logged(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1), NO_BOOTSTRAP = Set(2), FROM_PROVIDER = Set(1),
    WINDOW = 0, CHANGES = Map(0 -> 1, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1), AHEAD = 1, REACTIONS = Set(2),
    AUTO_START = Set(0, 1, 2), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 1,
    REQUESTS = Set("retry"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_CRASHES = 0
  ).*
}
