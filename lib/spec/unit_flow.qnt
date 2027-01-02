// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// A change of the host while data flows: the changes of `unit_change.qnt`
// and the data flow of `mcg.qnt` on one graph.
//
// This model states a design, like the two models it joins. It imports both
// whole. Every step of DrasiLib and of the state of a component is a step
// of `unit_change`, and every step of the data is an action of `mcg`. The
// model adds only what joins them: what the flow does when the object of a
// node is exchanged, for a component that keeps its data and for one that
// does not. It checks that the rules of both models hold together
// while a definition is applied, best effort or all-or-nothing, and that
// every change ends with data flowing again.
//
// The example: `orders` is a source and `big-orders` reads it. `email`
// reads `big-orders`.
//
// What it describes:
// - UF1. The flow follows the states, as in `graph_flow.qnt` (G1, G4, G5, G10).
//   Data flows through a component only while it is Running. A `stop` with
//   `StopMode::Drain` is the drain of the flow, and it returns when the
//   drain is over. A `stop` with `StopMode::Abort`, for a change that says stop
//   (`unit_change`, rule H1) or after a failure, ends the processing at once,
//   and the component gives back what it had read. A component without an
//   object has no position. A component that starts empty takes its place on
//   its inputs only when each of its senders has an object (G10).
// - UF2. A switch (`graph_flow`, rule G6). Before a planned change the
//   component is asked what gets lost by the change. When the staged
//   object becomes the object of the node (`unit_change`, rule H2), the
//   component keeps its data or begins again, as it answered. A component
//   that keeps its data goes on from where the old object stopped, as after
//   a stop and a start: its positions, its buffers, its epoch and its
//   numbers stay, and no reader loses its place. Any other component begins
//   again: the old object gives up its position, the output begins again
//   with a new epoch, and each reader restarts completely (B7). A switch
//   back, when a change is put back (H4), follows the same answer. So a
//   change that is put back puts the settings back, and the data only of a
//   component that keeps its data. With either way of stopping, such a
//   component processes each record exactly once across the switch and the
//   switch back: where it was stopped at once, the new object goes on with the
//   record that the old one had read and not processed.
// - UF3. A staged object takes no part in the flow. It reads nothing and
//   sends nothing before the switch (H3). A sender that has only a staged
//   object has no object yet (G10).
// - UF4. An update on the same object changes nothing in the flow. The
//   component goes on from where it was. A component begins again only
//   with a new object that does not keep the data, or when its sender began
//   again (`mcg`, B7).
// - UF5. A reader that is in error (`graph_flow`, rule G9). The graph fails
//   a component that is Running and has lost its place by a push (`mcg`,
//   rule S3): it calls `stop` with `StopMode::Abort`, and the component is
//   Failed with a failure that the graph does not retry. That can happen
//   to a component that a change stopped for a switch: its sender goes on
//   meanwhile (S5). The error ends when the component begins again with a
//   new object. A new object that keeps the data keeps the error too: the
//   graph fails the component again when it is Running again.
// - UF6. A removal (`graph_flow`, rule G5, and `component_state`, rule P5). What
//   is removed with drain-then-stop finishes from the senders to the readers,
//   and each of them, and each reader that stays, gets all that the one before
//   it sent, apart from the losses that G5 names. A component that leaves, or
//   that has stopped because its sender leaves, holds no reader back, as G5
//   says. No other part of the change, and no later change, takes anything of
//   that away: as long as a component works for the removal, no exchange of it
//   or of a component before it begins, the graph takes no new object of one
//   before it, none is added before it (`unit_change`, rule H6), and none before
//   it restarts completely. Without that wait a reader that is exchanged is
//   stopped before its sender has finished. And when a sender begins again, each
//   component after it restarts completely (B7), and what it had still to finish
//   is thrown away. That can come from an exchange, from a component that is
//   added again, and from a restart that is still due after one of these. An
//   exchange that has begun goes on, and a component after it finishes only when
//   the new object works or has failed. So when it keeps its data, its exchange
//   costs no result of another sender.
//
// UF1 to UF6 say what joins the two models where neither of them speaks.
//
// What DrasiLib has today. Read in the code on 2027-01-01. The graph tells the
// flow which object a component has and whether that object keeps the data
// (`Report`, `Object::keeps_data`; graph-flow/src/graph_flow.rs), and runs of
// this model replay on the flow (graph-flow/tests/flow/replay.rs). The runner
// exchanges the two objects (`Runner::built_with`,
// graph-runner/src/runner.rs), and the controller of the graph says when
// (`switch.rs` and `open_change.rs`, lib/src/graph/engine/controller). The
// headers of `unit_change.qnt` and `mcg.qnt` name the other symbols and list
// where DrasiLib differs from each. What the header of `component_state.qnt`
// says of an update during a removal, under rule P5, is here too (UF6).
//
// The environment is that of the two models: the definitions that the host
// gives, the time limit of an open change, the failures of hooks and of
// processing, and the changes that the outside gives a source.
//
// Abstracted away:
// - The switch of the flow that the user sets (`graph_flow`, rule G3). It
//   is on for every component here.
// - The logged graph, and a restart of the process.
// - A change of the connections. A definition changes settings here, and
//   the connections stay. In some instances it also adds or removes a
//   component.
// - A drain that an update on the same object asks for.
// - A request of the host for one component (start, stop, retry). So no
//   start request ends the error of a component here.
// - The question to a component what a planned change loses
//   (`Component::loses`, components/contracts/src/contract/component.rs). An
//   example says which components answer that they keep their data (`KEEPS`).
// - A buffer that changes its size (`mcg`, rules S8 and S9).
//
// The record `g` has fields for the checks only: the components whose
// object was exchanged (`switched`), those that kept their data at an
// exchange (`kept`), how many times each component began again with a new
// object (`begun`), the readers that lost their place because a sender
// began again (`senderBegan`), the components that took their place while a
// sender had no object (`early`), the components that a change stopped at once
// while a record waited for them (`gaveBack`), the connections on which a
// component has still to process something because of a removal (`owed`), and
// those of them on which that is everything (`owedAll`). No step reads them.
//
// Bounds: two or three components, at most two changes of a source, one
// change of the host (two or three in two instances with a removal), and at
// most one failure. MAX_REQUESTS also bounds the stops that DrasiLib makes for
// a switch (`unit_change`, Bounds): `theBoundHoldsNothingBack` says that the
// bound of an instance is large enough.
module unit_flow {
  const N: int                                // the components are 0 to N - 1
  const CONNECTIONS: Set[(int, int, int)]     // (sender, OUT port of the sender, reader)
  const SIZE: (int, int) -> int               // the size of the buffer of each OUT port
  const NO_BOOTSTRAP: Set[int]                // B1: the components that start empty
  const WINDOW: int                           // C5: the ticks a join waits for a sender that lags
  const CHANGES: int -> int                   // how many changes the outside gives each source
  const TIME: (int, int) -> int               // the Source Time of the change (source, number)
  const AUTO_START: Set[int]
  const RETRY_LIMIT: int
  const WAYS: Set[str]                        // H1: how a change can stop components: "Drain" (drain-then-stop), "Abort" (stop)
  const MAX_REQUESTS: int
  const MAX_FAULTS: int
  const VERSIONS: int
  const FIRST: int -> int                     // the definition that the builder gives
  const KINDS: Set[str]                       // the boundaries that an update can need: "InPlace", "Recreate"
  const ALLOWED: Set[str]                     // what the host and the environment do (`unit_change`)
  const MAX_CHANGES: int
  const KEEPS: Set[int]                       // UF2: the components that answer that they keep their data

  import unit_change(
    N = N, INPUTS = CONNECTIONS.map(k => (k._1, k._3)), AUTO_START = AUTO_START,
    RETRY_LIMIT = RETRY_LIMIT, WAYS = WAYS, MAX_REQUESTS = MAX_REQUESTS, MAX_FAULTS = MAX_FAULTS,
    VERSIONS = VERSIONS, FIRST = FIRST, KINDS = KINDS, ALLOWED = ALLOWED, MAX_CHANGES = MAX_CHANGES, MAX_REFUSALS = 1,
    HOST_REQUESTS = 0
  ) as U from "./unit_change"

  // In `mcg` the switch of every component is off at first, and `mcg` has no
  // command, failure, restart or start by a person of its own here: this
  // model drives them.
  import mcg(
    N = N, CONNECTIONS = CONNECTIONS, SIZE = SIZE, NO_BOOTSTRAP = NO_BOOTSTRAP, FROM_PROVIDER = Set(),
    WINDOW = WINDOW, READ_AHEAD = 1, CHANGES = CHANGES, TIME = TIME, SKIPS = Set(),
    OFF_AT_FIRST = 0.to(N - 1), TARGETS = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_FAILURES = 0, MAX_RESTARTS = 0,
    GROWS = Set(), SIZES = Set(), MAX_RESIZES = 0, MAX_STARTS = 0
  ) as F from "./mcg"

  // ------------------------------------------------------------------
  // What joins the two models
  // ------------------------------------------------------------------

  type Joint = {
    // The components whose object the flow has taken note of.
    live: Set[int],
    // The settings of the two objects of each node, as the flow last saw
    // them.
    seen: int -> (int, int),
    // UF2: the components whose present object has not processed yet.
    fresh: Set[int],
    // UF5: the components that the graph has failed because they are in
    // error (S3), until they have a new object.
    errors: Set[int],
    // For the checks only: the components whose object was exchanged, and
    // those that kept their data at an exchange.
    switched: Set[int],
    kept: Set[int],
    // For the checks only: how often each component began again with a new
    // object, and the readers that lost their place because a sender began
    // again (B7).
    begun: int -> int,
    senderBegan: Set[int],
    // For the checks only: the components that took their place while a
    // sender had no object (G10 of `graph_flow`).
    early: Set[int],
    // For the checks only: the components that a change stopped at once while a
    // record waited for them.
    gaveBack: Set[int],
    // For the checks only (P5): the connections on which a component has still
    // to process something because of a removal with drain-then-stop, and those
    // of them on which that is everything that the sender sends.
    owed: Set[F::Conn],
    owedAll: Set[F::Conn],
  }
  var g: Joint

  pure val ALL: Set[int] = 0.to(N - 1)
  def flow(c: int): str = F::w.flow.get(c)
  def runs(c: int): bool = U::runs(c)

  // UF6, as G5 in `graph_flow`: the component is removed, and its `stop` has
  // failed for good. Nothing more is taken from it, so it processes no more.
  def isGivenUp(c: int): bool = U::isRemoved(c) and U::stopHasFailed(c)
  // UF6, as G5 in `graph_flow`: the component leaves the graph for good, until it
  // has a new object.
  def hasLeft(c: int): bool = U::isRemoved(c) or
    (F::w.leaves.contains(c) and (not(U::hasObject(c)) or not(g.live.contains(c))))
  // UF6, as G5 in `graph_flow`: once it is off, nothing more comes from the
  // component until it begins its output again, so nobody waits for it. One that
  // had not begun itself yet still holds its readers.
  def leavesForGood(c: int): bool = or {
    hasLeft(c),
    F::w.phase.get(c) == "Ready" and F::sendersOf(c).exists(d => hasLeft(d)),
    F::w.leaves.contains(c) and F::hasLost(F::w, c),
  }
  def leavingChange(c: int): bool = F::w.leaves.contains(c) != leavesForGood(c)
  // For the checks only: the same from the states alone. (One that stays and had
  // not begun yet when its own sender left does not count, as in `graph_flow`.)
  def isLeavingOrGone(c: int): bool = {
    def goes(d) = U::isRemoved(d) or not(U::isInGraph(d))
    goes(c) or (F::w.phase.get(c) == "Ready" and F::sendersOf(c).exists(d => goes(d)))
  }
  def withWhatLeaves: F::World =
    if (ALL.exists(c => leavingChange(c))) F::after(F::w, { ...F::w, leaves: ALL.filter(c => leavesForGood(c)) }) else F::w

  // What the flow has to do for a component after a step of its state
  // (UF1).
  def flowEvent(c: int): str =
    if (flow(c) == "On" and U::stops(c) and not(U::stoppedAtOnce(c)) and not(isGivenUp(c))) "drain"
    else if (flow(c) == "On" and not(runs(c))) "stop"
    else if (flow(c) == "Draining" and not(runs(c)) and (not(U::stops(c)) or U::stoppedAtOnce(c) or isGivenUp(c))) "stop"
    else if (flow(c) == "Off" and runs(c)) "start"
    else ""
  // UF2: the staged object has become the object of the node.
  def exchanged(c: int): bool = {
    val now = U::objects(c)
    val was = g.seen.get(c)
    now._1 != was._1 and now._1 == was._2
  }
  // The object of the component is gone, the component has a new object,
  // its objects were exchanged, or only their settings changed.
  def objectEvent(c: int): str =
    if (g.live.contains(c) and not(U::hasObject(c))) "gone"
    else if (not(g.live.contains(c)) and U::hasObject(c)) "new"
    else if (g.live.contains(c) and exchanged(c)) "exchanged"
    else if (U::objects(c) != g.seen.get(c)) "noted"
    else ""
  // UF5: a component is Running and in error, and the graph has not failed
  // it yet.
  def errorDue(c: int): bool = and {
    flowEvent(c) == "", objectEvent(c) == "", runs(c), F::inError(F::w, c), not(g.errors.contains(c)),
  }
  // The components for which the flow has not followed the state yet, or
  // the state has not followed the flow.
  def behind: Set[int] = ALL.filter(c => flowEvent(c) != "" or objectEvent(c) != "" or errorDue(c) or leavingChange(c))
  def inStep: bool = behind == Set()
  // For the checks only: the readers that have lost their place now because
  // a sender began again (B7), and not by a push (S3).
  def lostNow: Set[int] = F::w.lost.exclude(F::w.off).map(k => k._3)

  // For the checks only (P5): the component finishes its work for a removal
  // with drain-then-stop, or runs on for it. It is removed, or a sender of it
  // is, and it is not stopped for anything else: it runs with its starting
  // data and with its place on each input, also when it waits for a sender, and
  // it has just been told to finish or has still to be told.
  def worksForARemoval(k: F::Conn): bool = and {
    U::isRemoved(k._1) or U::isRemoved(k._3),
    flow(k._3) == "On", F::w.placed.contains(k), F::w.phase.get(k._3) == "Ready",
    not(F::hasLost(F::w, k._3)), not(U::hasFailure(k._3)), not(U::endsItsWorkAtOnce(k._3)),
  }
  // For the checks only, as in `graph_flow` (S1): the sender has ceased for a
  // reason of its own, or one before it has. Here that is a failure, or it has
  // still to load.
  def ceasedByItself(d: int): bool =
    F::w.since.get(d) != -1 and not(isLeavingOrGone(d) and flow(d) == "Off") and not(U::isOnItsWayBack(d))
  // For the checks only (P5): the component has processed what it is to process
  // on `k`, and it has its place there. That is every record from before it was
  // told to finish. It is everything when the component still ran as the
  // removal of the sender began: then it finishes after the sender. A sender
  // that has ceased by itself holds the component (S1): then it is only what was
  // logged before that. When the component waits already for another sender, such
  // a one keeps it where it is (S2).
  def isProcessed(k: F::Conn): bool = {
    val n = F::w.done.get(k)
    val told = F::w.drainAt.get(k._3)
    val ceased = F::sendersOf(k._3).filter(d => ceasedByItself(d)).map(d => F::w.since.get(d))
    val limits = if (g.owedAll.contains(k) or told == 0) ceased else ceased.union(Set(told))
    val staysHeld = F::w.mode.get(k._3) == "Held" and ceased != Set() and F::sendersOf(k._3).size() > 1
    and {
      F::w.placed.contains(k),
      g.owedAll.contains(k) implies flow(k._1) == "Off",
      n == F::end(F::w, F::portOf(k)) or staysHeld or limits.exists(t => F::recordOf(F::w, k, n + 1).at >= t),
    }
  }
  // For the checks only: a failure ends the work of a component, and so does a
  // `stop` that has failed for good when the component is removed, and a removal
  // that says stop. A push takes the place of a component that is too slow (S3).
  // So nothing is owed any more. A component that stays in the graph and whose
  // `stop` has failed for good still owes what it has, until a sender of it
  // begins again and takes its place (B7).
  def isExcused(c: int): bool = or {
    U::hasFailure(c), isGivenUp(c), U::stopHasFailed(c) and F::hasLost(F::w, c), U::aRemovalStoppedItAtOnce(c),
    F::inError(F::w, c),
  }
  def owedNow: Set[F::Conn] = CONNECTIONS.filter(k => and {
    g.owed.contains(k) or worksForARemoval(k), not(isExcused(k._3)), not(flow(k._3) == "Off" and isProcessed(k)),
  })
  def owedAllNow: Set[F::Conn] = owedNow.filter(k =>
    g.owedAll.contains(k) or (U::isRemoved(k._1) and worksForARemoval(k)))

  // A command of this model is not one of the commands that `mcg` counts.
  pure def notCounted(x: F::World, y: F::World): F::World = { ...y, used: x.used }
  // UF1, UF5: the component has no position any more, and nothing that it
  // read. It is not in error any more.
  pure def released(x: F::World, c: int): F::World = {
    val y = F::givenBack(x, c)
    { ...y, placed: y.placed.exclude(F::inputsOf(c)), lost: y.lost.exclude(F::inputsOf(c)),
      off: y.off.exclude(F::inputsOf(c)) }
  }
  // UF2: the component begins again, as in a complete restart (B6, B7, A6).
  pure def begunAgain(x: F::World, c: int): F::World = {
    val y = F::restarted(x, c)
    { ...y, phase: y.phase.set(c, if (F::isSource(c)) "Ready" else "New") }
  }
  // UF1, as G10 in `graph_flow`: a component that does not load from its
  // inputs waits for the object of each of its senders before it takes its
  // place on any of them. A staged object is not yet the object of its node
  // (UF3), so a sender that has only a staged object has none here.
  def withoutAnObject(c: int): Set[int] = F::sendersOf(c).filter(d => not(g.live.contains(d)))
  def waitsForAnObject(c: int): bool = not(F::fromInputs(c)) and withoutAnObject(c) != Set()
  // P5, H6: a component does not restart completely (B6) while one after it
  // works for a removal. Its output would begin again, and that one would lose
  // what it has still to finish (B7).
  def restartWaits(c: int): bool = ALL.exists(d => c != d and F::above(d).contains(c) and U::worksForARemoval(d))
  // What can still happen by itself in the flow. This is `F::busy`, asked
  // about the flow without the step that waits under G10, as in
  // `graph_flow`. No component starts from a provider here.
  def without(waiting: Set[int]): F::World =
    { ...F::w, phase: ALL.mapBy(c => if (waiting.contains(c)) "Waiting" else F::w.phase.get(c)) }
  def waitToBegin: Set[int] = ALL.filter(c => waitsForAnObject(c) and F::canBegin(F::w, c))
  def busyFlow: bool = F::busy(without(waitToBegin))
  // A step of the flow can be taken now. That is less: a complete restart that
  // waits for the end of a removal is still to come.
  def canStep: bool = F::busy(without(waitToBegin.union(ALL.filter(c => restartWaits(c) and F::canRestart(F::w, c)))))

  // ------------------------------------------------------------------
  // The steps
  // ------------------------------------------------------------------

  action init = all {
    U::init,
    F::init,
    g' = { live: Set(), seen: ALL.mapBy(_ => (0, 0)), fresh: Set(), errors: Set(), switched: Set(), kept: Set(),
           begun: ALL.mapBy(_ => 0), senderBegan: Set(), early: Set(), gaveBack: Set(), owed: Set(), owedAll: Set() },
  }

  // The flow follows the state of one component, at once: no other step is
  // taken before it. UF5: in the same way the state of a component follows
  // its error. UF2: an exchange changes nothing in the flow of a component
  // that keeps its data. The failure that the graph has on record for its
  // error is gone with the old object, and the error stays (UF5).
  action follow = {
    val c = F::least(behind, N)
    val a = flowEvent(c)
    val o = objectEvent(c)
    val fails = errorDue(c)
    val begins = o == "new" or (o == "exchanged" and not(KEEPS.contains(c)))
    // For the checks only: an exchange that has begun goes on during a removal.
    // When the new object begins its output again, each component after it
    // restarts completely (B7), as without a removal, and owes nothing more. That
    // is so only when the stop for the exchange came before the removal.
    def restartsWithIt(r) = and {
      o == "exchanged", begins, r != c, F::above(r).contains(c), not(U::anUpdateCameDuringARemoval),
    }
    val x0 = withWhatLeaves
    val x1 = if (a != "") notCounted(F::w, F::commanded(x0, c, a)) else x0
    val x2 =
      if (o == "gone") released(x1, c)
      else if (o == "new") begunAgain(x1, c)
      else if (o == "exchanged" and begins) begunAgain(released(x1, c), c)
      else x1
    all {
      F::w' = if (a == "" and o != "gone" and not(begins)) x0 else F::after(F::w, x2),
      g' = {
        live: if (o == "gone") g.live.exclude(Set(c)) else if (o == "new") g.live.union(Set(c)) else g.live,
        seen: g.seen.set(c, U::objects(c)),
        fresh:
          if (begins) g.fresh.union(Set(c))
          else if (a == "start") g.fresh.exclude(Set(c))
          else g.fresh,
        errors:
          if (fails) g.errors.union(Set(c))
          else if (o == "gone" or o == "exchanged") g.errors.exclude(Set(c))
          else g.errors,
        switched: if (o == "exchanged") g.switched.union(Set(c)) else g.switched,
        kept: if (o == "exchanged" and not(begins)) g.kept.union(Set(c)) else g.kept,
        begun: if (begins) g.begun.setBy(c, n => n + 1) else g.begun,
        senderBegan: g.senderBegan.union(lostNow),
        early: g.early,
        gaveBack:
          if (a == "stop" and U::endsItsWorkAtOnce(c) and F::inputsOf(c).exists(k =>
                F::w.placed.contains(k) and F::w.done.get(k) < F::end(F::w, F::portOf(k)))) g.gaveBack.union(Set(c))
          else g.gaveBack,
        owed: owedNow.filter(k => not(restartsWithIt(k._3))),
        owedAll: owedAllNow.filter(k => not(restartsWithIt(k._3))),
      },
      if (fails) U::failsForAnErrorOfTheFlow(c) else U::nothingChanges,
    }
  }

  // UF1: `stop` returns only for a component that does not process any
  // more: its drain is over, or the stop ended the processing at once.
  def free: Set[int] = ALL.filter(c => flow(c) == "Off")

  // The record for the checks after a step that is no switch.
  def noted: Joint = { ...g, senderBegan: g.senderBegan.union(lostNow), owed: owedNow, owedAll: owedAllNow }

  // UF1, G10: the step `begin` of `mcg`, for a component that does not wait
  // for the object of a sender. For the checks, the step notes a component
  // that takes its place on a sender that has no object.
  action begin = {
    nondet c = ALL.oneOf()
    all {
      not(waitsForAnObject(c)),
      F::canBegin(F::w, c),
      F::w' = F::after(F::w, F::begun(F::w, c)),
      g' = if (F::sendersOf(c).exists(d => not(U::hasObject(d)))) { ...noted, early: g.early.union(Set(c)) } else noted,
    }
  }

  // P5: the step `restart` of `mcg`, for a component that does not wait.
  action restart = {
    nondet c = ALL.oneOf()
    all { not(restartWaits(c)), F::canRestart(F::w, c), F::w' = F::after(F::w, F::restarted(F::w, c)) }
  }

  // The steps of the data: those of `mcg`, without its commands, its
  // failures, its restart of the process, its start by a person and its
  // changes of a size. One of them waits under G10.
  action dataStep = any {
    all {
      any {
        F::create, F::take, F::process, F::hold, F::openStreams, F::finishLoad, restart,
        F::finishDrain, F::tick,
      },
      g' = noted,
    },
    begin,
  }

  action step =
    if (not(inStep)) follow
    else any {
      all { U::stepWhere(free), F::w' = F::w, g' = noted },
      all { dataStep, U::nothingChanges },
    }

  // ------------------------------------------------------------------
  // The checks. Each names the rules that it tests.
  // ------------------------------------------------------------------

  // [UF1] The flow is as the states say. The flow is on exactly in a
  // component that is Running. A drain runs only in a component that is
  // Running, or whose `stop` has not returned.
  val dataFlowsOnlyThroughARunningComponent = inStep implies ALL.forall(c => and {
    (flow(c) == "On") == runs(c),
    flow(c) == "Draining" implies (runs(c) or U::stops(c)),
  })

  // Every rule of `mcg` that is a rule of both graphs holds while a
  // definition is applied.
  val theRulesOfTheFlowHold = F::theSharedRulesHold

  // Every rule of `unit_change` holds while data flows.
  val theRulesOfAChangeHold = U::theRulesOfAChangeHold

  // UF5: the one step of a state that this model adds.
  action anErrorFailsAComponent = {
    val c = F::least(behind, N)
    all { not(inStep), errorDue(c), U::failsForAnErrorOfTheFlow(c) }
  }
  // [UF5] Each step of DrasiLib and of a state is a step of `unit_change`,
  // or the failure of a component that is in error.
  temporal onlyStepsOfAChange = always((any { U::step, anErrorFailsAComponent }).orKeep(U::everyVariable))

  // [UF1, UF5] A component without an object has no position and has read
  // nothing: no sender keeps a record for it. It is not in error.
  val aComponentWithoutAnObjectHoldsNoPlace = inStep implies ALL.forall(c => U::hasObject(c) or and {
    flow(c) == "Off",
    F::inputsOf(c).forall(k => not(F::w.placed.contains(k)) and not(F::w.lost.contains(k)) and not(F::w.off.contains(k))),
    F::w.inside.get(c) == [],
    not(g.errors.contains(c)),
  })

  // [UF5, S3] A component that the graph failed for its error has its
  // failure, stays in error and does not run until it has a new object.
  // (With a new object that keeps the data, the graph fails it again.)
  val aComponentThatFailedForItsErrorStaysFailed = inStep implies g.errors.forall(c => and {
    F::inError(F::w, c), not(runs(c)), U::hasFailure(c),
  })

  // [UF2, UF3] A new object that has not processed yet has nothing of the
  // object before it: no step, no record in its buffers and no position.
  // This holds after a switch and after a switch back.
  val aNewObjectBeginsAgain = ALL.forall(c => not(g.fresh.contains(c)) or and {
    flow(c) != "On",
    F::w.steps.get(c) == 0,
    F::portsOf(c).forall(p => F::w.buf.get(p) == [] and F::w.base.get(p) == 0),
    F::inputsOf(c).forall(k => not(F::w.placed.contains(k))),
    F::w.inside.get(c) == [],
  })

  // [UF2, UF4, S3] A component begins its output again only with a new
  // object that does not keep the data, or when its sender began again
  // (B7). A component whose sender did not begin again has begun at most
  // once while its object was not exchanged, and as often as it got such an
  // object when it was. A put-back that builds a component again gives it a
  // second object too (`unit_change`, rule H4), and so does a definition that
  // adds a component again which an earlier one had removed. So an update on the
  // same object, a stop and a start of the same object, a switch of a component
  // that keeps its data, and a push that takes its place begin nothing again by
  // themselves.
  val onlyANewObjectBeginsAgain = ALL.forall(c => or {
    g.senderBegan.contains(c),
    F::w.epoch.get(c) <= 1,
    (U::u.swaps.contains(c) or U::wasBuiltAgain(c) or U::wasAddedAgain(c)) and F::w.epoch.get(c) == g.begun.get(c),
  })

  // [UF2] A component that answers that it keeps its data keeps it at every
  // switch: it never begins again for an exchange of its object. (A removal
  // erases its data. When it is added again, it begins again.)
  val aComponentThatKeepsItsDataGoesOn = and {
    g.kept.subseteq(KEEPS),
    g.switched.intersect(KEEPS).subseteq(g.kept),
    KEEPS.forall(c => g.senderBegan.contains(c) or U::wasAddedAgain(c) or F::w.epoch.get(c) <= 1),
  }

  // [UF1, H1] A component that a change stops at once processes nothing more
  // with the object that it has.
  val aComponentThatStopsAtOnceDoesNotDrain =
    inStep implies ALL.forall(c => U::endsItsWorkAtOnce(c) implies flow(c) == "Off")

  // [UF2] A component that keeps its data processes each record exactly once
  // across an exchange and across a put-back, with either way of stopping. It
  // gets each record once and in order, from the position that its starting data
  // gave it, and when the graph is at rest with every component Running it has
  // processed every record. (A component whose sender began again restarted
  // completely: B7.)
  val aComponentThatKeepsItsDataProcessesEachRecordOnce = F::aReaderGetsEachRecordOnceAndInOrder and
    ((atRest and allRun and U::nothingNeedsFixing) implies KEEPS.forall(c => g.senderBegan.contains(c)
      or F::inputsOf(c).forall(k => F::w.cover.get(k) == F::end(F::w, F::portOf(k)))))

  // [UF6, P5] Nothing more is taken from a component whose removal waits because
  // its `stop` has failed for good: it processes no more.
  val nothingIsTakenFromASenderThatIsGivenUp = inStep implies ALL.forall(c => isGivenUp(c) implies flow(c) == "Off")

  // [P5, UF6] Nothing is lost through a removal with drain-then-stop. A
  // component that is removed finishes the records that wait for it when it is
  // told to finish. A component that takes input from one that is removed runs
  // on with the object that it has until that one has finished, and has
  // processed all that it sent when it has finished itself. No other part of
  // the change, and no later change, takes anything of that away: an exchange
  // of an object at another place of the graph neither stops one of them too
  // early, nor makes a sender of it begin again. (This speaks of a component
  // that runs with its starting data and has its place on each input when the
  // removal begins. When a component has begun to finish, a later removal of its
  // sender changes nothing: it finishes what was there before, and what comes
  // after that is lost. A sender that has failed, or has still to load, holds it,
  // and what is logged after that is lost too (S1), also when a second sender
  // fails while it waits (S2). A sender that had stopped for a new object before
  // the removal began, and that does not keep its data, begins its output again,
  // and so the component restarts completely (B7). When the stop for the new
  // object comes later, what is lost counts. Its own failure ends its work, and
  // so does a `stop` that has failed for good. A sender that stays never waits,
  // so a push can take the place of a component that is too slow, also while it
  // finishes (S3). A later removal that says stop ends the work of its readers at
  // once. A reader that stays and whose own `stop` has failed for good holds
  // nobody back: when its sender is added again and begins again, what the reader
  // has still to process is lost.)
  val nothingIsLostThroughARemoval = inStep implies owedNow.forall(k => flow(k._3) != "Off")

  // The flow never stops by itself: whenever nothing more can happen in
  // the flow by itself, no drain is still running, and each component has
  // processed everything or has, at or before it, a component whose flow
  // is not on.
  val theFlowNeverStopsByItself = not(inStep) or busyFlow or F::workIsDone(F::w)

  // Nothing more can happen by itself, here or in the flow.
  def atRest: bool = inStep and not(busyFlow) and U::atRest

  // The graph names why. When nothing more can happen by itself, each
  // component has processed everything, or a component at or before it
  // does not run and has a cause that the graph names.
  val everyWaitHasACauseThatTheGraphNames = atRest implies ALL.forall(c => or {
    not(U::hasObject(c)) and not(U::hasACause(c)),
    F::upToDate(F::w, c),
    F::above(c).exists(d => not(runs(d)) and U::hasACause(d)),
  })

  // [UF1, UF3] A component that starts empty takes its place on its inputs
  // only when each of its senders has an object, and a staged object does
  // not count (`graph_flow`, rule G10). A component that loads from its
  // inputs could never take it before: each sender must run to give its
  // state (`mcg`, B2 and A7).
  val aPlaceIsTakenOnlyWhenEachSenderHasAnObject = g.early == Set() and ALL.forall(c =>
    (F::fromInputs(c) and F::w.phase.get(c) == "Loading") implies withoutAnObject(c) == Set())

  // [UF1] The first object of a component restarts no reader: before it, no
  // reader has a place on the component, so none has a place to lose.
  val theFirstObjectOfASenderRestartsNoReader = CONNECTIONS.forall(k =>
    F::w.epoch.get(k._1) >= 1 or (not(F::w.placed.contains(k)) and not(F::w.lost.contains(k))))

  // The component is Running with its switch on, and waits under G10.
  def waitsToBegin(c: int): bool = and {
    runs(c), flow(c) == "On", F::w.phase.get(c) != "Ready", not(F::inError(F::w, c)), waitsForAnObject(c) }

  // [UF1] The graph names the cause of a wait for an object: each sender
  // without an object, when nothing more can happen by itself.
  val aWaitForAnObjectHasThatSenderAsItsCause = atRest implies ALL.forall(c =>
    waitsToBegin(c) implies withoutAnObject(c).forall(d => not(runs(d)) and U::hasACause(d)))

  // [UF1] The notice of S1 goes on down the graph, also while a component
  // waits for the object of a sender. The check of `mcg` with this name says
  // nothing about such a moment: there a component that can begin is busy.
  val theNoticeGoesOnAlsoDuringAWaitForAnObject =
    not(inStep) or busyFlow or ALL.forall(r => F::w.since.get(r) != -1 or F::inputsOf(r).forall(k =>
      F::w.since.get(k._1) == -1 or F::isOver(F::w, k._1)))

  def allRun: bool = ALL.forall(c => runs(c))
  def allDone: bool = ALL.forall(c => F::upToDate(F::w, c))

  // [UF2] The graph has its data after every change. Whenever every
  // component is Running, nothing needs fixing and nothing more can happen,
  // every component has processed everything: after a change that was
  // applied whole, and after a change that was put back.
  val theGraphHasItsDataAfterAChange = (atRest and allRun and U::nothingNeedsFixing) implies allDone

  // [UF1] No drain is stuck. Whenever no step of the data can be taken, no
  // `stop` still waits for its drain.
  val noDrainIsStuck = (inStep and not(canStep)) implies
    ALL.forall(c => not(U::stops(c) and not(U::stopHasFailed(c)) and flow(c) != "Off"))

  // [UF1] `stop` returns only after the drain: a component that left
  // Stopping in the last step of a state does not drain any more.
  val stopReturnsOnlyAfterTheDrain = ALL.forall(c =>
    U::leftStopping(c) implies flow(c) != "Draining")

  // Every check that must hold in every state, together.
  val allTheRulesHold = and {
    dataFlowsOnlyThroughARunningComponent, theRulesOfTheFlowHold, theRulesOfAChangeHold,
    aComponentWithoutAnObjectHoldsNoPlace, aNewObjectBeginsAgain, onlyANewObjectBeginsAgain,
    aComponentThatKeepsItsDataGoesOn, aComponentThatKeepsItsDataProcessesEachRecordOnce,
    aComponentThatStopsAtOnceDoesNotDrain,
    aComponentThatFailedForItsErrorStaysFailed,
    theFlowNeverStopsByItself, everyWaitHasACauseThatTheGraphNames, theGraphHasItsDataAfterAChange,
    noDrainIsStuck, stopReturnsOnlyAfterTheDrain,
    aPlaceIsTakenOnlyWhenEachSenderHasAnObject, theFirstObjectOfASenderRestartsNoReader,
    aWaitForAnObjectHasThatSenderAsItsCause, theNoticeGoesOnAlsoDuringAWaitForAnObject,
    nothingIsLostThroughARemoval, nothingIsTakenFromASenderThatIsGivenUp,
  }

  // ------------------------------------------------------------------
  // Things finish. Each check here is about a whole run, not about one
  // state. It holds for every run in which no step that DrasiLib, the graph
  // or a component can take by itself stays untaken for ever.
  // ------------------------------------------------------------------

  action ownStep =
    if (not(inStep)) follow
    else any {
      all { U::ownStepWhere(free), F::w' = F::w, g' = noted },
      all { dataStep, U::nothingChanges },
    }
  // H7: the time limit of an open change passes.
  action limitPasses = all { inStep, U::limitPasses, F::w' = F::w, g' = noted }

  // Nothing is in progress: the flow has followed the states, no step of
  // the data can be taken, and DrasiLib and the graph have no step to take.
  def quiet: bool = inStep and not(busyFlow) and not(U::changing)

  // [UF1] Every stop returns. A component whose `stop` is running leaves
  // Stopping, or its `stop` has failed. So the drain of every switch ends.
  temporal everyStopReturns = weakFair(ownStep, (U::everyVariable, F::w, g)) implies
    ALL.forall(c => always(U::stops(c) implies eventually(not(U::stops(c)) or U::stopHasFailed(c))))

  // [H4, H7] Every open change ends while data flows: it is applied whole
  // or put back, at the latest when its time limit passes.
  temporal everyChangeEnds =
    (weakFair(ownStep, (U::everyVariable, F::w, g)) and weakFair(limitPasses, (U::everyVariable, F::w, g))) implies
      always(U::open implies eventually(not(U::open)))

  // The graph comes to rest. Whatever the host does, the time comes when
  // nothing is in progress.
  temporal theGraphComesToRest =
    (weakFair(ownStep, (U::everyVariable, F::w, g)) and weakFair(limitPasses, (U::everyVariable, F::w, g))) implies
      always(eventually(quiet))

  // The bound on requests of an instance never holds DrasiLib back.
  val theBoundHoldsNothingBack = U::theBoundHoldsNothingBack

  // Witness. The same without the steps that are taken by themselves.
  temporal theGraphComesToRestWithNoStepTaken = always(eventually(quiet))

  // Every wait ends once its cause is fixed. If the time comes from which
  // every component is Running, the time comes from which every component
  // has processed everything.
  temporal aWaitEndsWhenItsCauseIsFixed = weakFair(ownStep, (U::everyVariable, F::w, g)) implies
    (eventually(always(allRun)) implies eventually(always(allDone)))

  // ------------------------------------------------------------------
  // Witnesses. Each says that something never happens, and is expected to
  // be violated: the model can do it.
  // ------------------------------------------------------------------

  def waitsForASender(r: int): bool = runs(r) and flow(r) == "On" and F::w.mode.get(r) == "Held"

  // The whole work is done with every component Running.
  val noWorkIsDone = not(inStep and allRun and allDone)
  // UF5. A component is Failed because a sender took its place.
  val noComponentFailsForItsError = g.errors == Set()
  // UF2. The whole work is done after a switch, with no put-back.
  val noWorkIsDoneAfterASwitch =
    not(atRest and allRun and allDone and g.switched != Set() and U::u.putBacks == 0)
  // UF2. The whole work is done after a change was put back and a
  // component was switched back.
  val noWorkIsDoneAfterASwitchBack = not(atRest and allRun and allDone and U::u.switchedBack)
  // U5. A component fails with the new settings, and the change is put
  // back: the graph is at rest with a component that has a failure.
  val noPutBackForAFailure = not(atRest and U::u.putBacks > 0 and ALL.exists(c => U::hasFailure(c)))
  // UF2. A component begins its output a third time: once for the switch,
  // and once more for the switch back.
  val noComponentBeginsAgainTwiceForOneChange = not(ALL.exists(c => F::w.epoch.get(c) >= 3))
  // UF2, B7. A reader begins again because its sender was switched, and
  // the reader itself was not.
  val noReaderBeginsAgainBehindASwitch =
    not(atRest and allRun and allDone and CONNECTIONS.exists(k =>
      g.switched.contains(k._1) and not(g.switched.contains(k._3)) and F::w.epoch.get(k._3) >= 2))
  // UF1. A component drains for its switch while the change is open.
  val noDrainForASwitch = not(U::open and ALL.exists(c => U::stops(c) and flow(c) == "Draining"))
  // UF3. A component processes a record while a change that changes it is
  // open and its new object is staged.
  val noComponentProcessesWhileItsNewObjectIsStaged =
    not(U::open and ALL.exists(c => U::objects(c)._2 != 0 and runs(c) and F::canProcess(F::w, c)))
  // UF1. A reader is Running and waits for its sender while a change is
  // open.
  val noReaderWaitsDuringAChange = not(U::open and CONNECTIONS.exists(k => waitsForASender(k._3)))
  // UF2. A component that keeps its data is switched, and the whole work is
  // done with no component begun again.
  val noComponentKeepsItsDataAtASwitch =
    not(atRest and allRun and allDone and g.kept != Set() and U::u.putBacks == 0 and ALL.forall(c => F::w.epoch.get(c) <= 1))
  // UF2. A change is put back, a component that keeps its data is switched
  // back, and the whole work is done with no component begun again.
  val noComponentKeepsItsDataAtASwitchBack =
    not(atRest and allRun and allDone and g.kept != Set() and U::u.switchedBack and ALL.forall(c => F::w.epoch.get(c) <= 1))
  // UF2. A change that says stop stops a component that keeps its data while a
  // record waits for it. The new object processes that record, and the whole
  // work is done with no component begun again.
  val noNewObjectGoesOnWithWhatWasGivenBack =
    not(atRest and allRun and allDone and g.gaveBack.intersect(g.kept) != Set() and U::u.putBacks == 0
      and ALL.forall(c => F::w.epoch.get(c) <= 1))
  // UF2. The same when the change is put back: the component is switched back.
  val noOldObjectGoesOnWithWhatWasGivenBack =
    not(atRest and allRun and allDone and g.gaveBack.intersect(g.kept) != Set() and U::u.switchedBack
      and ALL.forall(c => F::w.epoch.get(c) <= 1))
  // UF2, B7. A sender that keeps its data is switched, and its reader, which
  // was not switched, did not begin again.
  val noReaderStaysBehindASwitch =
    not(atRest and allRun and allDone and CONNECTIONS.exists(k =>
      g.kept.contains(k._1) and not(g.switched.contains(k._3)) and F::w.epoch.get(k._3) <= 1))
  // UF2, B7. A component that keeps its data restarts completely all the
  // same, because its sender began again.
  val noComponentThatKeepsItsDataRestartsBehindItsSender =
    not(atRest and allRun and allDone and ALL.exists(c => g.kept.contains(c) and g.senderBegan.contains(c) and F::w.epoch.get(c) >= 2))
  // UF5. A component that keeps its data lost its place while it was
  // stopped for its switch, and the graph fails it with its new object.
  val noComponentThatKeptItsDataFailsForItsError = not(g.kept.exists(c => g.errors.contains(c)))
  // UF1. A component is Running and waits for the object of a sender.
  val noReaderWaitsForTheObjectOfASender = not(inStep and ALL.exists(c => waitsToBegin(c)))
  // UF6. A component is removed. It has still to process a record, and the new
  // object of its reader is ready. The reader runs on with the object that it
  // has.
  def waitsFor(k: F::Conn): bool = F::w.placed.contains(k) and F::w.done.get(k) < F::end(F::w, F::portOf(k))
  def isReadyToSwitch(c: int): bool = runs(c) and U::objects(c)._2 != 0 and U::objects(c)._2 == U::u.config.get(c)
  val noReaderRunsOnBesideItsNewObject = not(inStep and CONNECTIONS.exists(k => and {
    U::isRemoved(k._1), flow(k._1) == "Draining", F::inputsOf(k._1).exists(j => waitsFor(j)), isReadyToSwitch(k._3) }))
  // UF6. A component is removed and has still to process a record of a sender
  // that stays. The new object of that sender is ready, and waits.
  val noSenderWaitsBesideItsNewObject = not(inStep and CONNECTIONS.exists(k => and {
    U::isRemoved(k._3), flow(k._3) == "Draining", waitsFor(k), isReadyToSwitch(k._1) }))
  // UF6. The same when a later definition gives the sender its new object and
  // says stop.
  val noSwitchWithStopWaitsForADrain = not(inStep and CONNECTIONS.exists(k => and {
    U::isRemoved(k._3), flow(k._3) == "Draining", waitsFor(k), isReadyToSwitch(k._1), U::saysStop(k._1) }))
  // UF6. A sender has left the graph, its reader has processed what it sent, and
  // the reader has a new object since.
  val noReaderIsSwitchedAfterTheLastResult = not(atRest and CONNECTIONS.exists(k => and {
    not(U::hasObject(k._1)), g.switched.contains(k._3), F::end(F::w, F::portOf(k)) > 0, F::w.done.get(k) == F::end(F::w, F::portOf(k)) }))
  // UF6. A component that has come again is built, while another one that is
  // removed has still a record to process. The graph does not take the object yet.
  val noBuildWaitsForARemoval = not(inStep and CONNECTIONS.exists(k => and {
    U::isRemoved(k._3), flow(k._3) == "Draining", waitsFor(k), ALL.exists(c => U::building(c)) }))
  // UF6. A sender has to restart completely, and its reader, which is removed,
  // has still a record of it to process. The restart waits.
  val noRestartWaitsForAReader = not(inStep and CONNECTIONS.exists(k => and {
    U::isRemoved(k._3), flow(k._3) == "Draining", waitsFor(k), F::canRestart(F::w, k._1) }))
  // UF6. A sender of a component stays and has ceased because its own sender
  // leaves. The component takes a record that another sender logged after that.
  val noReaderGoesOnBesideOneThatLostItsSender = not(inStep and CONNECTIONS.exists(k => CONNECTIONS.exists(j => and {
    k._3 == j._3, U::isInGraph(k._1), not(U::isRemoved(k._1)), isLeavingOrGone(k._1), flow(k._1) == "Off",
    F::w.placed.contains(j), F::w.done.get(j) < F::w.read.get(j),
    F::recordOf(F::w, j, F::w.read.get(j)).at >= F::w.since.get(k._1) })))
  // P5, UF6. A sender has finished for its removal, and its last record waits
  // for a component that is not told to finish yet: another sender of it, which
  // keeps its data, is not back from its switch.
  val noReaderWaitsForASwitchBeforeItFinishes = not(inStep and CONNECTIONS.exists(k => CONNECTIONS.exists(j => and {
    k._3 == j._3, U::isRemoved(k._1), flow(k._1) == "Off", runs(k._3), F::w.done.get(k) < F::end(F::w, F::portOf(k)),
    U::isOnItsWayBack(j._1), KEEPS.contains(j._1), not(runs(j._1)) })))
  // UF6. The `stop` of a component that is removed has failed for good, and its
  // sender runs with a new object.
  val noSwitchBesideARemovalThatFailed = not(atRest and CONNECTIONS.exists(k =>
    isGivenUp(k._3) and g.switched.contains(k._1) and runs(k._1)))
  // UF4. A component gets new settings on the same object, and the whole
  // work is done with no component begun again.
  val noUpdateOnTheSameObjectKeepsTheFlow =
    not(atRest and allRun and allDone and U::u.revision > 1 and U::u.putBacks == 0
      and g.switched == Set() and ALL.forall(c => F::w.epoch.get(c) <= 1 and U::objects(c)._1 == U::u.config.get(c)))
}


// The pair `orders` (0) -> `big-orders` (1). The host gives one definition
// with new settings for one component or both, best effort. The update
// needs a new object, or is made on the same object.
// check: unit_flow_best_effort invariant allTheRulesHold holds
// check: unit_flow_best_effort invariant theBoundHoldsNothingBack holds
// check: unit_flow_best_effort temporal onlyStepsOfAChange holds
// check: unit_flow_best_effort temporal everyStopReturns holds
// check: unit_flow_best_effort temporal everyChangeEnds holds
// check: unit_flow_best_effort temporal theGraphComesToRest holds
// check: unit_flow_best_effort temporal aWaitEndsWhenItsCauseIsFixed holds
// check: unit_flow_best_effort temporal theGraphComesToRestWithNoStepTaken violated -- witness: the builder's definition is there, and no step is taken
// check: unit_flow_best_effort invariant noWorkIsDone violated -- witness: both are Running and `big-orders` has processed every change
// check: unit_flow_best_effort invariant noWorkIsDoneAfterASwitch violated -- witness: a component has its new object, and the whole work is done
// check: unit_flow_best_effort invariant noReaderBeginsAgainBehindASwitch violated -- witness: `orders` is switched, and `big-orders` restarts completely
// check: unit_flow_best_effort invariant noUpdateOnTheSameObjectKeepsTheFlow violated -- witness: new settings on the same object, and no component begins again
module unit_flow_best_effort {
  import unit_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2),
    AUTO_START = Set(0, 1), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 2, MAX_FAULTS = 0,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("InPlace", "Recreate"),
    ALLOWED = Set("apply"), MAX_CHANGES = 1, KEEPS = Set()
  ).*
}

// The same pair. The host gives one all-or-nothing definition, and the time
// limit of the change can pass. So the change is applied whole, or it is
// put back and a component that was switched is switched back. Nothing
// fails here: a failure is in the examples at the end of this file, with
// one change of `orders`.
// check: unit_flow_all_or_nothing invariant allTheRulesHold holds
// check: unit_flow_all_or_nothing invariant theBoundHoldsNothingBack holds
// check: unit_flow_all_or_nothing invariant noWorkIsDoneAfterASwitch violated -- witness: the change is applied whole, and the whole work is done
// check: unit_flow_all_or_nothing invariant noWorkIsDoneAfterASwitchBack violated -- witness: the change is put back, a component is switched back, and the whole work is done
// check: unit_flow_all_or_nothing invariant noComponentBeginsAgainTwiceForOneChange violated -- witness: a component begins again for the switch and again for the switch back
// check: unit_flow_all_or_nothing invariant noDrainForASwitch violated -- witness: `big-orders` drains for its switch while the change is open
// check: unit_flow_all_or_nothing invariant noComponentProcessesWhileItsNewObjectIsStaged violated -- witness: the old object goes on while the new one is staged
// check: unit_flow_all_or_nothing invariant noReaderWaitsDuringAChange violated -- witness: `big-orders` waits while `orders` is switched
// check: unit_flow_all_or_nothing invariant noComponentFailsForItsError violated -- witness: `big-orders` is stopped for its switch, `orders` goes on past its buffer, the change is put back, and the graph fails `big-orders`
module unit_flow_all_or_nothing {
  import unit_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2),
    AUTO_START = Set(0, 1), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 4, MAX_FAULTS = 0,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing", "limit"), MAX_CHANGES = 1, KEEPS = Set()
  ).*
}

// The chain `orders` (0) -> `big-orders` (1) -> `email` (2). The host gives
// one all-or-nothing definition that needs a new object for one component
// or more. Nothing fails and the time limit does not pass, so the change is
// applied whole: a change that is put back is in the example above.
// check: unit_flow_chain invariant allTheRulesHold holds
// check: unit_flow_chain invariant theBoundHoldsNothingBack holds
// check: unit_flow_chain invariant noWorkIsDoneAfterASwitch violated -- witness: the change is applied whole, and `email` has processed everything
// check: unit_flow_chain invariant noReaderBeginsAgainBehindASwitch violated -- witness: `big-orders` is switched, and `email` restarts completely
module unit_flow_chain {
  import unit_flow(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1), NO_BOOTSTRAP = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1, 2), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 3, MAX_FAULTS = 0,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1, 2 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing"), MAX_CHANGES = 1, KEEPS = Set()
  ).*
}

// The whole-run checks of the all-or-nothing example, on the same graph
// with the same definitions and one change of `orders` in place of two. On
// the example above, a check of whole runs does not end in a useful time.
// Here the time limit can pass, and nothing fails.
// check: unit_flow_limit_finish invariant allTheRulesHold holds
// check: unit_flow_limit_finish invariant theBoundHoldsNothingBack holds
// check: unit_flow_limit_finish temporal onlyStepsOfAChange holds
// check: unit_flow_limit_finish temporal everyStopReturns holds
// check: unit_flow_limit_finish temporal everyChangeEnds holds
// check: unit_flow_limit_finish temporal theGraphComesToRest holds
// check: unit_flow_limit_finish temporal aWaitEndsWhenItsCauseIsFixed holds
module unit_flow_limit_finish {
  import unit_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 4, MAX_FAULTS = 0,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing", "limit"), MAX_CHANGES = 1, KEEPS = Set()
  ).*
}

// The same, where a component can fail once and the time limit does not
// pass: a failure puts the change back.
// check: unit_flow_failure_finish invariant allTheRulesHold holds
// check: unit_flow_failure_finish invariant theBoundHoldsNothingBack holds
// check: unit_flow_failure_finish invariant noPutBackForAFailure violated -- witness: a component fails with the new settings, and the change is put back
// check: unit_flow_failure_finish temporal onlyStepsOfAChange holds
// check: unit_flow_failure_finish temporal everyStopReturns holds
// check: unit_flow_failure_finish temporal everyChangeEnds holds
// check: unit_flow_failure_finish temporal theGraphComesToRest holds
// check: unit_flow_failure_finish temporal aWaitEndsWhenItsCauseIsFixed holds
module unit_flow_failure_finish {
  import unit_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 4, MAX_FAULTS = 1,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing"), MAX_CHANGES = 1, KEEPS = Set()
  ).*
}

// The same with both: a component can fail once, and the time limit can
// pass. The rules of one state are checked here. A check of whole runs
// needs eight minutes on this example, so the two examples above have them.
// check: unit_flow_limit_and_failure invariant allTheRulesHold holds
// check: unit_flow_limit_and_failure invariant theBoundHoldsNothingBack holds
module unit_flow_limit_and_failure {
  import unit_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 4, MAX_FAULTS = 1,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing", "limit"), MAX_CHANGES = 1, KEEPS = Set()
  ).*
}

// The pair again, where both components answer that they keep their data.
// The host gives one all-or-nothing definition, and the time limit of the
// change can pass. A switch and a switch back change nothing in the flow:
// no component begins again. `big-orders` can lose its place while it is
// stopped for its switch, and it is then Failed with its new object.
// check: unit_flow_keeps invariant allTheRulesHold holds
// check: unit_flow_keeps invariant theBoundHoldsNothingBack holds
// check: unit_flow_keeps invariant noComponentKeepsItsDataAtASwitch violated -- witness: the change is applied whole, and the whole work is done with no component begun again
// check: unit_flow_keeps invariant noComponentKeepsItsDataAtASwitchBack violated -- witness: the change is put back, a component is switched back, and the whole work is done with no component begun again
// check: unit_flow_keeps invariant noReaderStaysBehindASwitch violated -- witness: `orders` is switched and keeps its data, and `big-orders` goes on
// check: unit_flow_keeps invariant noComponentThatKeptItsDataFailsForItsError violated -- witness: `big-orders` is stopped for its switch, `orders` goes on past its buffer, and the graph fails `big-orders` with its new object
module unit_flow_keeps {
  import unit_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2),
    AUTO_START = Set(0, 1), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 4, MAX_FAULTS = 0,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing", "limit"), MAX_CHANGES = 1, KEEPS = Set(0, 1)
  ).*
}

// The same, where only `big-orders` keeps its data, and the time limit does
// not pass. When `orders` is switched, it begins again, and `big-orders`
// restarts completely behind it (B7), whatever it answered. Nothing fails
// by itself here, so only an error of the flow puts a change back:
// `big-orders` loses its place while it is stopped for its switch, its new
// object is Failed for the error, and that failure of a part puts the
// change back.
// check: unit_flow_reader_keeps invariant allTheRulesHold holds
// check: unit_flow_reader_keeps invariant theBoundHoldsNothingBack holds
// check: unit_flow_reader_keeps invariant noComponentKeepsItsDataAtASwitch violated -- witness: only `big-orders` is switched, and no component begins again
// check: unit_flow_reader_keeps invariant noComponentThatKeepsItsDataRestartsBehindItsSender violated -- witness: both are switched, `orders` begins again, and `big-orders` restarts completely
// check: unit_flow_reader_keeps invariant noPutBackForAFailure violated -- witness: `big-orders` keeps its data and its error, its new object is Failed, the change is put back, and `big-orders` is Failed
module unit_flow_reader_keeps {
  import unit_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2),
    AUTO_START = Set(0, 1), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 4, MAX_FAULTS = 0,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing"), MAX_CHANGES = 1, KEEPS = Set(1)
  ).*
}

// The whole-run checks for components that keep their data, with one change
// of `orders`. The time limit can pass, and nothing fails.
// check: unit_flow_keeps_finish invariant allTheRulesHold holds
// check: unit_flow_keeps_finish invariant theBoundHoldsNothingBack holds
// check: unit_flow_keeps_finish temporal onlyStepsOfAChange holds
// check: unit_flow_keeps_finish temporal everyStopReturns holds
// check: unit_flow_keeps_finish temporal everyChangeEnds holds
// check: unit_flow_keeps_finish temporal theGraphComesToRest holds
// check: unit_flow_keeps_finish temporal aWaitEndsWhenItsCauseIsFixed holds
module unit_flow_keeps_finish {
  import unit_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 4, MAX_FAULTS = 0,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing", "limit"), MAX_CHANGES = 1, KEEPS = Set(0, 1)
  ).*
}

// The pair once more, with the two ways of a change (H1). Both components keep
// their data, and each switch is made with drain-then-stop or with stop. The
// change is applied or put back.
// check: unit_flow_ways invariant allTheRulesHold holds
// check: unit_flow_ways invariant aComponentThatKeepsItsDataProcessesEachRecordOnce holds
// check: unit_flow_ways invariant theBoundHoldsNothingBack holds
// check: unit_flow_ways temporal everyStopReturns holds
// check: unit_flow_ways temporal everyChangeEnds holds
// check: unit_flow_ways temporal theGraphComesToRest holds
// check: unit_flow_ways invariant noNewObjectGoesOnWithWhatWasGivenBack violated -- witness: `big-orders` is stopped at once for its switch while an order waits for it, and the new object processes that order
// check: unit_flow_ways invariant noOldObjectGoesOnWithWhatWasGivenBack violated -- witness: the same when the change is put back, and `big-orders` is switched back
// check: unit_flow_ways invariant noDrainForASwitch violated -- witness: with drain-then-stop `big-orders` drains for its switch
module unit_flow_ways {
  import unit_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1), RETRY_LIMIT = 0, WAYS = Set("Drain", "Abort"), MAX_REQUESTS = 4, MAX_FAULTS = 0,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing", "limit"), MAX_CHANGES = 1, KEEPS = Set(0, 1)
  ).*
}

// The pair again, where `big-orders` starts empty (B1). The host gives one
// all-or-nothing definition, a component can fail once, and the time limit
// does not pass. `big-orders` can be Running before `orders` has an object:
// it then waits, and the first object of `orders` restarts nothing. A
// switch of `orders` still restarts it.
// check: unit_flow_empty_reader invariant allTheRulesHold holds
// check: unit_flow_empty_reader invariant theBoundHoldsNothingBack holds
// check: unit_flow_empty_reader temporal onlyStepsOfAChange holds
// check: unit_flow_empty_reader temporal everyStopReturns holds
// check: unit_flow_empty_reader temporal everyChangeEnds holds
// check: unit_flow_empty_reader temporal theGraphComesToRest holds
// check: unit_flow_empty_reader temporal aWaitEndsWhenItsCauseIsFixed holds
// check: unit_flow_empty_reader invariant noReaderWaitsForTheObjectOfASender violated -- witness: `big-orders` is Running before `orders` has an object, and reads nothing
// check: unit_flow_empty_reader invariant noWorkIsDone violated -- witness: both are Running and `big-orders` has processed every change
// check: unit_flow_empty_reader invariant noReaderBeginsAgainBehindASwitch violated -- witness: `orders` is switched, and `big-orders` restarts completely
module unit_flow_empty_reader {
  import unit_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(1), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 4, MAX_FAULTS = 1,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing"), MAX_CHANGES = 1, KEEPS = Set()
  ).*
}

// A removal beside an exchange (UF6). One definition removes a component and
// gives another one settings that need a new object, in the chain `orders` (0)
// -> `big-orders` (1) -> `email` (2). It comes when every component runs.
// check: unit_flow_removal invariant allTheRulesHold holds
// check: unit_flow_removal invariant theBoundHoldsNothingBack holds
// check: unit_flow_removal invariant noReaderRunsOnBesideItsNewObject violated -- witness: `big-orders` is removed and has still to send, the new object of `email` is ready, and `email` runs on with the old one
// check: unit_flow_removal invariant noSenderWaitsBesideItsNewObject violated -- witness: `big-orders` is removed and an order waits for it, and the new object of `orders` is ready and waits
// check: unit_flow_removal invariant noReaderIsSwitchedAfterTheLastResult violated -- witness: `big-orders` has left the graph, `email` has processed its result, and then `email` got its new object
module unit_flow_removal {
  import unit_flow(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1), NO_BOOTSTRAP = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1, 2), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 3, MAX_FAULTS = 0,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1, 2 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "membership", "whileAllRun", "removeAndSwitch"), MAX_CHANGES = 1, KEEPS = Set()
  ).*
}

// The same with a join: `left` (0) and `right` (1) -> `joined` (2). When `left`
// is removed and `right` gets a new object that begins again, `joined` would
// restart completely and lose what `left` has sent. And when `joined` is
// removed with `left`, it does not wait for `left` with what `right` has sent.
// check: unit_flow_removal_join invariant allTheRulesHold holds
// check: unit_flow_removal_join invariant theBoundHoldsNothingBack holds
// check: unit_flow_removal_join invariant noReaderIsSwitchedAfterTheLastResult violated -- witness: `left` has left the graph, `joined` has processed its change, and then `joined` got its new object
module unit_flow_removal_join {
  import unit_flow(
    N = 3, CONNECTIONS = Set((0, 0, 2), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1), NO_BOOTSTRAP = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 1, 2 -> 0), TIME = Map((0, 1) -> 1, (1, 1) -> 2),
    AUTO_START = Set(0, 1, 2), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 3, MAX_FAULTS = 0,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1, 2 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "membership", "whileAllRun", "removeAndSwitch"), MAX_CHANGES = 1, KEEPS = Set()
  ).*
}

// The diamond: `orders` (0) is read by `big-orders` (1) and `rush-orders` (2),
// and `email` (3) reads both. One definition removes one or more of them. When
// `orders` and `rush-orders` leave, `big-orders` stays and has finished first,
// and `email` still gets the last result of `rush-orders`.
// check: unit_flow_removal_diamond invariant allTheRulesHold holds
// check: unit_flow_removal_diamond invariant theBoundHoldsNothingBack holds
// check: unit_flow_removal_diamond invariant noReaderGoesOnBesideOneThatLostItsSender violated -- witness: `big-orders` has ceased because `orders` leaves, and `email` takes what `rush-orders` sent after that
module unit_flow_removal_diamond {
  import unit_flow(
    N = 4, CONNECTIONS = Set((0, 0, 1), (0, 0, 2), (1, 0, 3), (2, 0, 3)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1, (2, 0) -> 1),
    NO_BOOTSTRAP = Set(), WINDOW = 0, CHANGES = Map(0 -> 1, 1 -> 0, 2 -> 0, 3 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1, 2, 3), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 2, MAX_FAULTS = 0,
    VERSIONS = 1, FIRST = Map(0 -> 1, 1 -> 1, 2 -> 1, 3 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "membership", "whileAllRun"), MAX_CHANGES = 1, KEEPS = Set()
  ).*
}

// `email` (2) reads `big-orders` (0), which keeps its data at a switch, and
// `rush-orders` (1), which does not. Two definitions, and each of them changes
// one component. So `big-orders` can be stopped for its new object when the
// second one removes `rush-orders`. The exchange goes on, `email` finishes only
// when `big-orders` works again, and it gets the last result of `rush-orders`.
// check: unit_flow_switch_and_removal invariant allTheRulesHold holds
// check: unit_flow_switch_and_removal invariant theBoundHoldsNothingBack holds
// check: unit_flow_switch_and_removal temporal theGraphComesToRest holds
// check: unit_flow_switch_and_removal invariant noReaderWaitsForASwitchBeforeItFinishes violated -- witness: `rush-orders` has finished for its removal, and `email` still runs on for its last result, because `big-orders` is not back yet
module unit_flow_switch_and_removal {
  import unit_flow(
    N = 3, CONNECTIONS = Set((0, 0, 2), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1), NO_BOOTSTRAP = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 1, 2 -> 0), TIME = Map((0, 1) -> 1, (1, 1) -> 2),
    AUTO_START = Set(0, 1, 2), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 3, MAX_FAULTS = 0,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1, 2 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "membership", "whileAllRun", "oneAtATime"), MAX_CHANGES = 2, KEEPS = Set(0)
  ).*
}

// The same with the pair `orders` (0) -> `big-orders` (1), where one thing can
// fail. When the `stop` of `big-orders` has failed for good, nothing more is
// taken from it, its removal waits for a retry, and the switch of `orders` goes
// on.
// check: unit_flow_removal_failure invariant allTheRulesHold holds
// check: unit_flow_removal_failure invariant theBoundHoldsNothingBack holds
// check: unit_flow_removal_failure temporal everyStopReturns holds
// check: unit_flow_removal_failure temporal theGraphComesToRest holds
// check: unit_flow_removal_failure invariant noSwitchBesideARemovalThatFailed violated -- witness: the `stop` of `big-orders` has failed for good, and `orders` runs with its new object
module unit_flow_removal_failure {
  import unit_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 2, 1 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 2),
    AUTO_START = Set(0, 1), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 2, MAX_FAULTS = 1,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "membership", "whileAllRun", "removeAndSwitch"), MAX_CHANGES = 1, KEEPS = Set()
  ).*
}

// The pair once more, with two definitions and the two ways of stopping. What is
// removed with drain-then-stop finishes, also when a second definition says
// stop.
// check: unit_flow_removal_ways invariant allTheRulesHold holds
// check: unit_flow_removal_ways invariant theBoundHoldsNothingBack holds
// check: unit_flow_removal_ways invariant noSwitchWithStopWaitsForADrain violated -- witness: `big-orders` is removed with drain-then-stop and an order waits for it. A second definition gives `orders` a new object and says stop, and that waits
module unit_flow_removal_ways {
  import unit_flow(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1), RETRY_LIMIT = 0, WAYS = Set("Drain", "Abort"), MAX_REQUESTS = 4, MAX_FAULTS = 0,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "membership", "whileAllRun"), MAX_CHANGES = 2, KEEPS = Set()
  ).*
}

// The chain `orders` (0) -> `big-orders` (1) -> `email` (2) with three
// definitions. Each of them adds or removes one component. So `orders` can leave
// and come again. Its output begins again then, and `big-orders` has to restart
// completely. A third definition removes `email` while a result waits for it.
// `email` gets that result: the graph takes the new object of `orders` only after
// that, and `big-orders` restarts only after that.
// check: unit_flow_three_definitions invariant allTheRulesHold holds
// check: unit_flow_three_definitions invariant theBoundHoldsNothingBack holds
// check: unit_flow_three_definitions invariant noBuildWaitsForARemoval violated -- witness: `orders` has come again and is built, and `email` has still a result to process for its removal
// check: unit_flow_three_definitions invariant noRestartWaitsForAReader violated -- witness: `orders` has begun again, `big-orders` has to restart completely, and `email` has still a result of it to process for its removal
module unit_flow_three_definitions {
  import unit_flow(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 1, (1, 0) -> 1), NO_BOOTSTRAP = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1),
    AUTO_START = Set(0, 1, 2), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 3, MAX_FAULTS = 0,
    VERSIONS = 1, FIRST = Map(0 -> 1, 1 -> 1, 2 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "membership", "whileAllRun", "oneAtATime"), MAX_CHANGES = 3, KEEPS = Set()
  ).*
}
