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
//   Each change of the flow that follows a state goes onto the line of
//   writes, as a command does. While the flow has not followed the states,
//   only `disk` takes a step.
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
//   outlives the crash. A component that has its place on `disk` keeps it. One
//   that has none waits until each of its senders is built again (G10).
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
// DrasiLib today: no code follows this design. The headers of
// `component_state.qnt` and `lcg.qnt` list where DrasiLib differs from the
// two models that this one joins.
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
  const MAX_REQUESTS: int
  const MAX_FAULTS: int
  // The requests for a component that the user makes: "start", "stop",
  // "pause", "restart", "replace", "remove", "retry", "resource" and
  // "shutdown". An addition is always possible.
  const REQUESTS: Set[str]
  const OFF_AT_FIRST: Set[int]                // G3: the components whose switch the user has off at first
  const COMMANDS: Set[str]                    // F2: the commands for the switch: "start", "stop", "drain"
  const MAX_COMMANDS: int
  const MAX_CRASHES: int                      // LG4

  import component_state(
    N = N, INPUTS = CONNECTIONS.map(k => (k._1, k._3)), MISFITS = Set(), USES = USES, AUTO_START = AUTO_START,
    RETRY_LIMIT = RETRY_LIMIT, MAX_REQUESTS = MAX_REQUESTS, MAX_FAULTS = MAX_FAULTS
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
  }
  var g: Joint

  pure val ALL: Set[int] = 0.to(N - 1)
  def comp(c: int): L::Component = L::comp(c)
  def flow(c: int): str = F::w.flow.get(c)
  def runs(c: int): bool = comp(c).state == L::Running
  // The graph called `stop` with `StopMode::Abort` on the component in the
  // last step of a state.
  def aborted(c: int): bool =
    L::s.calls.exists(k => k.component == c and k.hook == L::StopHook and k.arg == L::Abort)

  // LG1: what the flow has to do for a component after a step of its state,
  // as in `graph_flow`.
  def flowEvent(c: int): str = {
    val st = comp(c).state
    if (flow(c) == "On" and st == L::Stopping and not(aborted(c))) "drain"
    else if (flow(c) == "On" and st != L::Running) "stop"
    else if (flow(c) == "Draining" and st != L::Running and (st != L::Stopping or aborted(c))) "stop"
    else if (flow(c) == "Off" and st == L::Running and g.on.contains(c)) "start"
    else ""
  }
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
  def behind: Set[int] = ALL.filter(c => flowEvent(c) != "" or objectEvent(c) != "" or errorEvent(c) != "")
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
  // What can still happen by itself in the flow, `disk` aside. This is
  // `F::busy`, asked about the flow without the two steps that wait under
  // G10, as in `graph_flow`.
  def busyFlow: bool = F::busy({ ...F::w, phase: ALL.mapBy(c =>
    if (waitsForAnObject(c) and (F::canBegin(F::w, c) or F::canFinishLoad(F::w, c))) "Waiting" else F::w.phase.get(c)) })

  // ------------------------------------------------------------------
  // The steps
  // ------------------------------------------------------------------

  action init = all {
    L::init,
    F::init,
    g' = { on: ALL.exclude(OFF_AT_FIRST), live: Set(), born: ALL.mapBy(c => 0), errors: Set(), stopped: Set(),
           early: Set(), wentOn: Set(), erasures: 0, commands: 0, crashes: 0 },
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
    val x1 = if (a != "") notCounted(F::w, F::commanded(F::w, c, a)) else F::w
    val x2 = if (o == "erased") released(x1, c) else if (begins) begunAgain(x1, c) else x1
    val x3 = if (e == "end") F::startedAgain(x2, c) else x2
    all {
      if (a != "" or o == "erased" or begins or e == "end") F::logged(F::after(F::w, x3), F::notes)
      else F::inMemory(F::w, F::notes),
      g' = { ...g,
        live: if (o == "gone") g.live.exclude(Set(c)) else if (o == "new") g.live.union(Set(c)) else g.live,
        born: if (o == "erased") g.born.set(c, 0) else if (begins) g.born.set(c, F::w.epoch.get(c) + 1) else g.born,
        errors: if (e == "fail") g.errors.union(Set(c))
                else if (e == "end" or o == "erased" or o == "gone") g.errors.exclude(Set(c))
                else g.errors,
        wentOn: if (o == "new" and not(begins)) g.wentOn.union(Set(c)) else g.wentOn,
        erasures: if (o == "erased") g.erasures + 1 else g.erasures },
      if (e == "fail") failsForItsError(c) else L::s' = L::s,
    }
  }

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
    all { REQUESTS.contains("retry"), any { L::requestCreateAgain, L::requestCleanupAgain } },
    all { REQUESTS.contains("resource"), any { L::requestRemoveResource, L::requestAddResource } },
    all { REQUESTS.contains("shutdown"), L::requestShutdown },
  }

  // For the checks: a component that takes its place on a sender that has no
  // object is noted.
  def notedEarly(c: int): Joint =
    if (F::sendersOf(c).exists(d => not(comp(d).object))) { ...g, early: g.early.union(Set(c)) } else g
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

  // The steps of the data: those of `lcg`, without its commands, its
  // failures, its crash, its start by a person and its changes of a size.
  // Two of them wait under G10.
  action dataStep = any {
    all {
      any { F::create, F::take, F::process, F::hold, F::openStreams, F::restart, F::finishDrain, F::tick, diskStep },
      g' = g,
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
      g' = { ...g,
        on: if (what == "start") g.on.union(Set(c)) else g.on.exclude(Set(c)),
        stopped: if (what == "stop") g.stopped.union(Set(c)) else g.stopped.exclude(Set(c)),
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
    g' = { ...g, live: Set(), errors: Set(), crashes: g.crashes + 1 },
  }

  action step = any {
    crash,
    if (not(inStep)) any { follow, all { diskStep, L::s' = L::s, g' = g } }
    else any {
      all { any { stateStep, request }, F::inMemory(F::w, F::notes), g' = g },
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
    L::nothingToFixRunsWhatItCan, L::everyWaitIsExplained, L::causeIsOwnOrAbsentProducerOrHeldResource,
    L::needsFixingMatchesTheStates, L::startedHasNoCause, L::entryHoldsBackWhatWaits,
    L::fixIsAValidRequest, L::noStartOrStopAfterFailedCreation, L::onlyAPendingNodeWaitsForItsChange,
    L::oneStepChangesOneComponent,
    L::callNamesTheStateBefore, L::stoppingCallsStop, L::onlyAFailureAborts, L::graphCountsItsRetries,
    L::creationFailedAfterItsCleanup, L::removalErasesSavedState,
    L::aProducerThatLeavesBlocksItsSubscribers, L::aRemovalThatWaitsIsACauseForItsSubscribers,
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

  // [LG6, S3] A component that the graph has failed for its error is in
  // error until a start request has made it Running again. While it is
  // Failed, the list of what needs fixing names it.
  val aComponentThatFailedForItsErrorIsNamed = g.errors.forall(c => and {
    F::inError(F::w, c),
    comp(c).state == L::Failed implies L::needsFixing.exists(k => k.root == c),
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
  def flowIsBusy: bool = busyFlow or F::line != [] or not(F::allAccepted(F::disk, F::accepted))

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
    busyFlow or ALL.forall(r => F::sendersOf(r).forall(s => F::w.since.get(s) == -1) or F::w.since.get(r) != -1)

  def allRun: bool = ALL.forall(c => runs(c))
  def allDone: bool = ALL.forall(c => F::upToDate(F::w, c))

  // [G8, LG4] The graph gets its data. Whenever every component is Running
  // with its switch on, nothing needs fixing and nothing more can happen,
  // every component has processed everything.
  val theGraphGetsItsData = (atRest and allRun and L::needsFixing == Set() and g.on == ALL) implies allDone

  // [G4, A12, L2] No drain is stuck. Whenever no step of the data can be
  // taken and `disk` has all, no `stop` still waits for its drain.
  val noDrainIsStuck = (inStep and not(flowIsBusy)) implies
    ALL.forall(c => not(comp(c).state == L::Stopping and not(comp(c).stalled) and flow(c) != "Off"))

  // Every check that must hold in every state, together.
  val allTheRulesHold = and {
    dataFlowsOnlyThroughARunningComponent, theRulesOfTheFlowHold, theRulesOfTheLogHold, theRulesOfTheStatesHold,
    aComponentWithoutAnObjectHasReadNothing, aComponentThatLeftTheGraphHoldsNoPlace, aNewObjectGoesOn,
    theFlowNeverStopsByItself, everyWaitHasACauseThatTheGraphNames, theGraphGetsItsData, noDrainIsStuck,
    stopReturnsOnlyAfterTheDrain, theFlowHasTheBeginningOfEachObject,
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
        F::inMemory(F::w, F::notes), g' = g,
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
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 0, MAX_REQUESTS = 0, MAX_FAULTS = 0,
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
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 0, MAX_REQUESTS = 2, MAX_FAULTS = 0,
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
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 0, MAX_REQUESTS = 0, MAX_FAULTS = 0,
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
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 0, MAX_REQUESTS = 1, MAX_FAULTS = 0,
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
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 0, MAX_REQUESTS = 1, MAX_FAULTS = 0,
    REQUESTS = Set("replace", "remove"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_CRASHES = 1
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
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 1, MAX_REQUESTS = 0, MAX_FAULTS = 1,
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
    AUTO_START = Set(0, 1, 2), USES = Set(), RETRY_LIMIT = 0, MAX_REQUESTS = 0, MAX_FAULTS = 0,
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
    AUTO_START = Set(0, 1, 2), USES = Set(), RETRY_LIMIT = 0, MAX_REQUESTS = 0, MAX_FAULTS = 0,
    REQUESTS = Set(), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_CRASHES = 1
  ).*
}
