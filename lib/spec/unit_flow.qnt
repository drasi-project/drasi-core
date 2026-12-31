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
//   drain is over. A component without an object has no position. A
//   component that starts empty takes its place on its inputs only when each
//   of its senders has an object (G10).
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
//   component that keeps its data.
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
//
// UF1 to UF5 say what joins the two models where neither of them speaks.
//
// DrasiLib: no code follows `mcg.qnt` yet, so no code follows this model.
// The headers of `unit_change.qnt` and `mcg.qnt` name the symbols and list
// where DrasiLib differs from each.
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
//   the connections stay.
// - A drain that an update on the same object asks for.
// - A request of the host for one component (start, stop, retry). So no
//   start request ends the error of a component here.
// - The question to a component what a planned change loses (in DrasiLib,
//   the assessment of an update). An example says which components answer
//   that they keep their data (`KEEPS`).
// - A buffer that changes its size (`mcg`, rules S8 and S9).
//
// The record `g` has four fields for the checks only: the components whose
// object was exchanged (`switched`), those that kept their data at an
// exchange (`kept`), how many times each component began again with a new
// object (`begun`), and the readers that lost their place because a sender
// began again (`senderBegan`). No step reads them.
//
// Bounds: two or three components, at most two changes of a source, one
// change of the host, and at most one failure. MAX_REQUESTS also bounds
// the stops that DrasiLib makes for a switch (`unit_change`, Bounds):
// `theBoundHoldsNothingBack` says that the bound of an instance is large
// enough.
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
    RETRY_LIMIT = RETRY_LIMIT, MAX_REQUESTS = MAX_REQUESTS, MAX_FAULTS = MAX_FAULTS,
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
  }
  var g: Joint

  pure val ALL: Set[int] = 0.to(N - 1)
  def flow(c: int): str = F::w.flow.get(c)
  def runs(c: int): bool = U::runs(c)

  // What the flow has to do for a component after a step of its state
  // (UF1).
  def flowEvent(c: int): str =
    if (flow(c) == "On" and U::stops(c) and not(U::stoppedAtOnce(c))) "drain"
    else if (flow(c) == "On" and not(runs(c))) "stop"
    else if (flow(c) == "Draining" and not(runs(c)) and (not(U::stops(c)) or U::stoppedAtOnce(c))) "stop"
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
  def behind: Set[int] = ALL.filter(c => flowEvent(c) != "" or objectEvent(c) != "" or errorDue(c))
  def inStep: bool = behind == Set()
  // For the checks only: the readers that have lost their place now because
  // a sender began again (B7), and not by a push (S3).
  def lostNow: Set[int] = F::w.lost.exclude(F::w.off).map(k => k._3)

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
  // What can still happen by itself in the flow. This is `F::busy`, asked
  // about the flow without the step that waits under G10, as in
  // `graph_flow`. No component starts from a provider here.
  def busyFlow: bool = F::busy({ ...F::w, phase: ALL.mapBy(c =>
    if (waitsForAnObject(c) and F::canBegin(F::w, c)) "Waiting" else F::w.phase.get(c)) })

  // ------------------------------------------------------------------
  // The steps
  // ------------------------------------------------------------------

  action init = all {
    U::init,
    F::init,
    g' = { live: Set(), seen: ALL.mapBy(_ => (0, 0)), fresh: Set(), errors: Set(), switched: Set(), kept: Set(),
           begun: ALL.mapBy(_ => 0), senderBegan: Set(), early: Set() },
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
    val x1 = if (a != "") notCounted(F::w, F::commanded(F::w, c, a)) else F::w
    val x2 =
      if (o == "gone") released(x1, c)
      else if (o == "new") begunAgain(x1, c)
      else if (o == "exchanged" and begins) begunAgain(released(x1, c), c)
      else x1
    all {
      F::w' = if (a == "" and o != "gone" and not(begins)) F::w else F::after(F::w, x2),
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
      },
      if (fails) U::failsForAnErrorOfTheFlow(c) else U::nothingChanges,
    }
  }

  // UF1: `stop` returns only for a component that does not process any
  // more: its drain is over, or the stop ended the processing at once.
  def free: Set[int] = ALL.filter(c => flow(c) == "Off")

  // The record for the checks after a step that is no switch.
  def noted: Joint = { ...g, senderBegan: g.senderBegan.union(lostNow) }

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

  // The steps of the data: those of `mcg`, without its commands, its
  // failures, its restart of the process, its start by a person and its
  // changes of a size. One of them waits under G10.
  action dataStep = any {
    all {
      any {
        F::create, F::take, F::process, F::hold, F::openStreams, F::finishLoad, F::restart, F::finishDrain, F::tick,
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
  // object when it was. So an update on the same object, a stop and a start
  // of the same object, a switch of a component that keeps its data, and a
  // push that takes its place begin nothing again by themselves.
  val onlyANewObjectBeginsAgain = ALL.forall(c => or {
    g.senderBegan.contains(c),
    F::w.epoch.get(c) <= 1,
    U::u.swaps.contains(c) and F::w.epoch.get(c) == g.begun.get(c),
  })

  // [UF2] A component that answers that it keeps its data keeps it at every
  // switch: it never begins again for an exchange of its object.
  val aComponentThatKeepsItsDataGoesOn = and {
    g.kept.subseteq(KEEPS),
    g.switched.intersect(KEEPS).subseteq(g.kept),
    KEEPS.forall(c => g.senderBegan.contains(c) or F::w.epoch.get(c) <= 1),
  }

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
    busyFlow or ALL.forall(r => F::sendersOf(r).forall(s => F::w.since.get(s) == -1) or F::w.since.get(r) != -1)

  def allRun: bool = ALL.forall(c => runs(c))
  def allDone: bool = ALL.forall(c => F::upToDate(F::w, c))

  // [UF2] The graph has its data after every change. Whenever every
  // component is Running, nothing needs fixing and nothing more can happen,
  // every component has processed everything: after a change that was
  // applied whole, and after a change that was put back.
  val theGraphHasItsDataAfterAChange = (atRest and allRun and U::nothingNeedsFixing) implies allDone

  // [UF1] No drain is stuck. Whenever no step of the data can be taken, no
  // `stop` still waits for its drain.
  val noDrainIsStuck = (inStep and not(busyFlow)) implies
    ALL.forall(c => not(U::stops(c) and not(U::stopHasFailed(c)) and flow(c) != "Off"))

  // [UF1] `stop` returns only after the drain: a component that left
  // Stopping in the last step of a state does not drain any more.
  val stopReturnsOnlyAfterTheDrain = ALL.forall(c =>
    U::leftStopping(c) implies flow(c) != "Draining")

  // Every check that must hold in every state, together.
  val allTheRulesHold = and {
    dataFlowsOnlyThroughARunningComponent, theRulesOfTheFlowHold, theRulesOfAChangeHold,
    aComponentWithoutAnObjectHoldsNoPlace, aNewObjectBeginsAgain, onlyANewObjectBeginsAgain,
    aComponentThatKeepsItsDataGoesOn,
    aComponentThatFailedForItsErrorStaysFailed,
    theFlowNeverStopsByItself, everyWaitHasACauseThatTheGraphNames, theGraphHasItsDataAfterAChange,
    noDrainIsStuck, stopReturnsOnlyAfterTheDrain,
    aPlaceIsTakenOnlyWhenEachSenderHasAnObject, theFirstObjectOfASenderRestartsNoReader,
    aWaitForAnObjectHasThatSenderAsItsCause, theNoticeGoesOnAlsoDuringAWaitForAnObject,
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
    AUTO_START = Set(0, 1), RETRY_LIMIT = 1, MAX_REQUESTS = 2, MAX_FAULTS = 0,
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
    AUTO_START = Set(0, 1), RETRY_LIMIT = 0, MAX_REQUESTS = 4, MAX_FAULTS = 0,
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
    AUTO_START = Set(0, 1, 2), RETRY_LIMIT = 0, MAX_REQUESTS = 3, MAX_FAULTS = 0,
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
    AUTO_START = Set(0, 1), RETRY_LIMIT = 0, MAX_REQUESTS = 4, MAX_FAULTS = 0,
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
    AUTO_START = Set(0, 1), RETRY_LIMIT = 0, MAX_REQUESTS = 4, MAX_FAULTS = 1,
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
    AUTO_START = Set(0, 1), RETRY_LIMIT = 0, MAX_REQUESTS = 4, MAX_FAULTS = 1,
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
    AUTO_START = Set(0, 1), RETRY_LIMIT = 0, MAX_REQUESTS = 4, MAX_FAULTS = 0,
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
    AUTO_START = Set(0, 1), RETRY_LIMIT = 0, MAX_REQUESTS = 4, MAX_FAULTS = 0,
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
    AUTO_START = Set(0, 1), RETRY_LIMIT = 0, MAX_REQUESTS = 4, MAX_FAULTS = 0,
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
    AUTO_START = Set(0, 1), RETRY_LIMIT = 0, MAX_REQUESTS = 4, MAX_FAULTS = 1,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing"), MAX_CHANGES = 1, KEEPS = Set()
  ).*
}
