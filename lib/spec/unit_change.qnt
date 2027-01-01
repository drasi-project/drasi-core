// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// A change of DrasiLib as a unit, carried out on the components of
// `component_state.qnt`.
//
// This model states a design, like the two models it joins.
// `drasilib_unit.qnt` says what a host is promised, and each change of a
// component is one step there. `component_state.qnt` says how a component
// moves from state to state. This model imports `component_state` whole and
// runs definitions on it: every step of a component is that model's own
// action. It adds what DrasiLib keeps beside the components: the accepted
// configuration, the settings of the object of each node, the staged
// object, and the all-or-nothing change that is open. It checks that the
// two models fit: what the host is promised holds on components that start,
// stop, fail and wait as `component_state` says.
//
// What it describes:
// - H1. DrasiLib asks the graph only for what the lifecycle model accepts.
//   An addition, a removal and the stop of a switch are requests of
//   `component_state` (`requestAdd`, `requestRemove`, `requestRestart`) for
//   one component, in a state in which that model takes them. An update in
//   place changes no state. A build of a staged object, a question to an
//   object and a put-back change nothing in a component.
// - H2. The switch. DrasiLib stops the active object if it is started (a
//   restart of `component_state`). When the object is at rest (Stopped,
//   Blocked or Failed), the staged object becomes the object of the node,
//   and the graph starts it as it starts any component that is to run. The
//   return of the stop and the exchange of the two objects are one
//   operation of the node: the graph does not start the old object again
//   in between. The switch is the one step that `component_state` does not
//   have: it makes a new object the object of a node without the states
//   Disposing, Pending and Creating. It adds no state and no transition: a
//   Failed component goes to Stopped or Blocked, and a component whose
//   damaged object comes back at a put-back (H3) goes from Stopped or
//   Blocked to Failed directly. The table has both. With this step every
//   property of `component_state` still holds, but one that speaks of that
//   model alone (`onlyAChangeOfAHostFailsAtRest`): here a component at rest
//   becomes Failed only when its damaged object comes back. A subscriber
//   of the component stays as it is through the switch, as through any stop
//   and start of its producer.
// - H3. The other object. After the switch the old object waits in the
//   staged place. DrasiLib disposes it when the new object has started, or
//   when the component is at rest and the graph does not start it. In an
//   open all-or-nothing change it is kept until the change ends, also when
//   a failure had damaged it. A damaged object that comes back at a put-back
//   is the object of its component again, and the component is Failed as it
//   was before the change: it goes there directly, and no hook is called.
//   The object is never started again
//   (`component_state`, P3): a start request replaces it. Outside an open
//   change a damaged object is not kept: it is disposed at the switch.
// - H4. An all-or-nothing change. DrasiLib prepares the bundle
//   (staged objects, and a question to each object that gets its update in
//   place). The preparation is isolated from the running graph: nothing of
//   the change reaches a component before DrasiLib applies it. A component
//   that is in the graph and is not built yet is a part of the running
//   graph: while the change is prepared, the graph builds it from the
//   settings from before the change, and DrasiLib begins to apply the
//   change only when no such build is in progress. DrasiLib then applies
//   the bundle, and puts it back when a part fails: a staged object
//   that cannot be built, an object that says no or refuses, an object
//   that cannot be stopped, and a failure of a component after it got the
//   settings of the change. A component that was Failed before DrasiLib
//   began to apply the change does not fail it, unless the graph then
//   builds it anew with the settings of the change and it fails again. A
//   put-back switches each component back to the object that it had, and
//   a component whose object was not kept gets its previous settings as it
//   gets any settings. That object can fail to start: the configuration is
//   back, and the component is Failed. A component that the change adds
//   and that waits for a producer that is not in the graph does not keep
//   the change open: the change ends as applied, and the component is
//   Blocked.
// - H5. What the host reads. The status is Changing while a component of
//   `component_state` has a step in progress or the graph has a step to
//   take, here or there, or a change is open. When it is Settled, each component that is not as
//   the accepted configuration says has a cause: the list of
//   `component_state`, or a new object that cannot be built.
// - H6. A component that an all-or-nothing change adds or removes. The
//   node of a new component is added at once, and it waits for its change
//   (`component_state`, `requestAddWithChange`): it is Pending, and the
//   graph does not build its object. DrasiLib builds the object as the
//   staged object of the node in the prepare step. When DrasiLib applies
//   the change, the graph takes that object as the object of the node, in
//   the state Creating, and starts it. If the change is put back, the node
//   is removed. The removals of the change are last: DrasiLib asks for
//   them when the change has ended, so a put-back erases no data.
// - H7. The end of an open change. Every all-or-nothing change has a time
//   limit, and the host can withdraw an open change. Both put it back.
//   The status is Changing while a change is open. DrasiLib does not rely
//   on the limit: an open change always has a step to take now.
//
// DrasiLib has the plan of an update as `UpdateBoundary` (`Pause`, `Stop`,
// `Replace`, stored as `InPlace`, `Restart`, `Recreate`; lib/AGENTS.md,
// "Updates are separate from the lifecycle"), and it carries a change out in
// lib/src/graph/engine/controller/reconcile. The headers of the two models
// list where DrasiLib differs from the design: today a node holds one
// object, and every change is best effort.
//
// The environment is that of `component_state` (the components and the
// requests for one component) and the host of `drasilib_unit` (definitions
// and a shutdown).
//
// Abstracted away:
// - What `drasilib_unit` covers alone: the store, the journal, request IDs,
//   refusals, snapshots, supplied objects, and the instance from process to
//   process.
// - A start and a stop of the instance. `component_state` has no stopped
//   instance: a component that is to run starts by itself.
// - An update in place that the object refuses in a best-effort change
//   (`drasilib_unit`, rule U4). So the other way from rest to Failed, a
//   component at rest that refuses a new setting, is not a step here.
// - The configuration that a creation in progress uses, outside the
//   preparation of a change (H4): an object that the graph builds has the
//   accepted settings when the creation returns, also when a change was put
//   back meanwhile.
// - The part that can be absent (`USES` is empty), and data.
//
// The record `checks` of the state is for the checks only: no step reads
// it. It keeps what the last steps did, so that a check can name a step
// that breaks a rule.
//
// Bounds: those of `component_state` (N, MAX_REQUESTS, MAX_FAULTS,
// RETRY_LIMIT), VERSIONS settings for each component, MAX_CHANGES accepted
// definitions and MAX_REFUSALS failures of a staged build, of a question and
// of an update. ALLOWED names what the host does in an instance.
// HOST_REQUESTS bounds the requests that the host makes for one component.
// MAX_REQUESTS bounds these together with the requests that DrasiLib makes
// by itself (the stop of a switch, and a removal), because they are all
// requests of `component_state` (H1). Each instance has a MAX_REQUESTS that
// never holds DrasiLib back (`theBoundHoldsNothingBack`).
module unit_change {
  const N: int
  const INPUTS: Set[(int, int)]
  const AUTO_START: Set[int]
  const RETRY_LIMIT: int
  const MAX_REQUESTS: int
  const MAX_FAULTS: int
  const VERSIONS: int
  // The definition that the builder gives.
  const FIRST: int -> int
  // The boundaries that an update can need: "InPlace", "Recreate".
  const KINDS: Set[str]
  // What the host and the environment do: "apply", "allOrNothing", "limit"
  // (the time limit of an open change passes), "withdraw", "membership"
  // (definitions that add and remove components), "start", "stop", "retry"
  // (requests for one component) and "shutdown".
  const ALLOWED: Set[str]
  const MAX_CHANGES: int
  const MAX_REFUSALS: int
  // How many requests for one component the host makes ("start", "stop",
  // "retry").
  const HOST_REQUESTS: int

  import component_state(
    N = N, INPUTS = INPUTS, MISFITS = Set(), USES = Set(), AUTO_START = AUTO_START,
    RETRY_LIMIT = RETRY_LIMIT, MAX_REQUESTS = MAX_REQUESTS, MAX_FAULTS = MAX_FAULTS
  ) as L from "./component_state"

  // ------------------------------------------------------------------
  // What DrasiLib keeps beside the components
  // ------------------------------------------------------------------

  type Config = int -> int

  type UpdateMode = str
  pure val NoUpdate: UpdateMode = ""
  pure val InPlace: UpdateMode = "InPlace"
  pure val Recreate: UpdateMode = "Recreate"

  type Phase = str
  pure val NoChange: Phase = ""
  pure val Preparing: Phase = "Preparing"
  pure val Applying: Phase = "Applying"

  // For the checks only: what the state does not show about the steps that
  // were taken. No step reads it.
  type ForTheChecks = {
    // The components whose switch was due when the last step of
    // `component_state` was taken.
    switchDue: Set[int],
    // The components whose other object was disposed while the start of the
    // object of the node was still to come or in progress.
    disposedEarly: Set[int],
    // The components of an open change that got its settings while the change
    // was still prepared.
    appliedEarly: Set[int],
    // The components of the open change that had a failure and no update to
    // take when DrasiLib began to apply the change.
    failedUnbuilt: Set[int],
    // The components that the graph built anew, with the settings of the open
    // change, after DrasiLib began to apply that change. A component that the
    // change removes is not one of them.
    builtAnew: Set[int],
    // Those of them that had a failure when DrasiLib ended the change as
    // applied.
    endedFailed: Set[int],
    // The components whose object is a damaged one that a switch back gave
    // them again.
    damagedIn: Set[int],
    // The components of the open change whose object the graph built by
    // itself while DrasiLib still prepared the change.
    builtLate: Set[int],
    // The components of the open change whose object the graph was building
    // when DrasiLib began to apply the change.
    beganDuringABuild: Set[int],
  }

  type Unit = {
    // The accepted configuration: the settings of each component, and 0 for
    // a component that it does not have.
    config: Config,
    revision: int,
    // The settings of the object of each node, and of its staged object.
    active: Config,
    staged: Config,
    // The boundary of the accepted update that is not applied yet.
    update: int -> UpdateMode,
    // The objects that said that they can take their update.
    agreed: Set[int],
    // The components whose new object could not be built.
    stale: Set[int],
    // The all-or-nothing change that is open.
    phase: Phase,
    previous: Config,
    limit: bool,
    kind: UpdateMode,
    // The components of the open change that had a failure on record when
    // DrasiLib began to apply it.
    failedBefore: Set[int],
    // H3: the components whose staged object is one that a failure had
    // damaged. An open change keeps it.
    damagedKept: Set[int],
    changes: int,
    refusals: int,
    // How many requests for one component the host made.
    asked: int,
    // Ghosts: the changes that were put back and that were applied whole,
    // the components that were switched, the components that a put-back
    // switches back, and whether a Failed component was switched and a
    // component was switched back.
    putBacks: int,
    bundles: int,
    swaps: Set[int],
    backs: Set[int],
    switchedFailed: bool,
    switchedBack: bool,
    // Ghosts: a shutdown ended an open change, the host withdrew one, and
    // the nodes that were added to wait for their change.
    closedByShutdown: bool,
    withdrawn: bool,
    awaited: Set[int],
    checks: ForTheChecks,
  }

  var u: Unit

  pure val COMPS: Set[int] = 0.to(N - 1)
  pure val NONE: Config = COMPS.mapBy(_ => 0)
  pure val CONFIGS: Set[Config] = COMPS.setOfMaps(0.to(VERSIONS))
  pure val NOBODY: Set[int] = Set()
  // The states of a component whose object is built and at rest.
  pure val REST: Set[str] = Set(L::Stopped, L::Blocked, L::Failed)

  def comp(c: int): L::Component = L::comp(c)
  def cfg(c: int): int = u.config.get(c)
  def active(c: int): int = u.active.get(c)
  def staged(c: int): int = u.staged.get(c)
  def mode(c: int): UpdateMode = u.update.get(c)
  def inGraph(c: int): bool = comp(c).state != L::NotInGraph
  def open: bool = u.phase != NoChange
  def changedBy(c: int): bool = open and u.previous.get(c) != cfg(c)
  def mayApply(c: int): bool = not(changedBy(c)) or u.phase == Applying
  // The open change adds the component, or removes it.
  def addedByChange(c: int): bool = changedBy(c) and u.previous.get(c) == 0
  def removedByChange(c: int): bool = changedBy(c) and cfg(c) == 0

  // The component is in the configuration, and its node has its object.
  def live(c: int): bool = and {
    not(L::s.shutdown), cfg(c) != 0, comp(c).object, active(c) != 0, comp(c).retire == L::NoRetirement,
  }

  // ------------------------------------------------------------------
  // Initial state: an empty graph, and the builder's definition.
  // ------------------------------------------------------------------

  action init = all {
    L::init,
    u' = {
      config: FIRST, revision: 1, active: NONE, staged: NONE, update: COMPS.mapBy(_ => NoUpdate),
      agreed: NOBODY, stale: NOBODY, phase: NoChange, previous: NONE, limit: false, kind: NoUpdate,
      failedBefore: NOBODY, damagedKept: NOBODY, changes: 0, refusals: 0, asked: 0, putBacks: 0, bundles: 0,
      swaps: NOBODY, backs: NOBODY, switchedFailed: false, switchedBack: false, closedByShutdown: false,
      withdrawn: false, awaited: NOBODY,
      checks: { switchDue: NOBODY, disposedEarly: NOBODY, appliedEarly: NOBODY, failedUnbuilt: NOBODY, builtAnew: NOBODY, endedFailed: NOBODY, damagedIn: NOBODY, builtLate: NOBODY, beganDuringABuild: NOBODY },
    },
  }

  // ------------------------------------------------------------------
  // What DrasiLib knows of the objects
  // ------------------------------------------------------------------

  // H4: the settings of an object that the graph builds by itself. The
  // preparation of an open change is isolated from the running graph: while
  // the change is prepared, the graph builds a component from the settings
  // from before the change.
  def builtWith(c: int): int =
    if (u.phase == Preparing and changedBy(c) and u.previous.get(c) != 0) u.previous.get(c) else cfg(c)
  // The graph has built the object of the node by itself, and DrasiLib has
  // not seen it yet.
  def newlyBuilt(c: int): bool = comp(c).object and active(c) == 0
  // The staged object of each node, as DrasiLib then knows it.
  def seenStaged(c: int): int =
    if (not(inGraph(c))) 0
    else if (newlyBuilt(c) and staged(c) == cfg(c)) 0
    else staged(c)

  // DrasiLib's record after it saw the objects that the graph built and
  // disposed by itself: a new object has the accepted settings, or the
  // settings from before a change that is still prepared (H4), and it then
  // has its update to take, like every other object of the change. The
  // staged object of a new node became its object, and a node that left the
  // graph has no staged object. A component that the graph built anew after
  // DrasiLib began to apply the open change has the settings of the change
  // from then on: a failure of it is no longer a failure from before the
  // change.
  def seen: Unit = { ...u,
    active: COMPS.mapBy(c => if (not(comp(c).object)) 0 else if (active(c) != 0) active(c) else builtWith(c)),
    staged: COMPS.mapBy(c => seenStaged(c)),
    update: COMPS.mapBy(c =>
      if (comp(c).object == (active(c) != 0)) mode(c)
      else if (newlyBuilt(c) and cfg(c) != 0 and builtWith(c) != cfg(c)) u.kind
      else NoUpdate),
    agreed: u.agreed.filter(c => comp(c).object == (active(c) != 0)),
    stale: u.stale.filter(c => comp(c).object == (active(c) != 0)),
    failedBefore: u.failedBefore.filter(c => not(newlyBuilt(c))),
    damagedKept: u.damagedKept.filter(c => seenStaged(c) != 0),
    checks: { ...u.checks,
      builtAnew: u.checks.builtAnew.union(
        if (u.phase == Applying) COMPS.filter(c => changedBy(c) and not(removedByChange(c)) and newlyBuilt(c))
        else NOBODY),
      appliedEarly: u.checks.appliedEarly.union(COMPS.filter(c => and {
        u.phase == Preparing, changedBy(c), newlyBuilt(c), cfg(c) != 0, builtWith(c) == cfg(c),
      })),
      damagedIn: u.checks.damagedIn.filter(c => comp(c).object),
      builtLate: u.checks.builtLate.union(
        if (u.phase == Preparing) COMPS.filter(c => changedBy(c) and newlyBuilt(c)) else NOBODY) },
  }
  def seeDue: bool = seen != u

  // ------------------------------------------------------------------
  // The plan
  // ------------------------------------------------------------------

  def canAdmit(c: int): bool = not(L::s.shutdown) and cfg(c) != 0 and L::validAdd(c)
  // The removals of an open change are last: DrasiLib asks for them when
  // the change has ended.
  def canRetire(c: int): bool = and {
    not(L::s.shutdown), cfg(c) == 0, not(removedByChange(c)), inGraph(c), comp(c).retire != L::Removal,
  }

  // The update needs a new object: its boundary says so, or the object is
  // Failed. An object that is Failed does not take an update on itself.
  def needsNew(c: int): bool = or {
    mode(c) == Recreate,
    mode(c) == InPlace and comp(c).state == L::Failed,
  }
  def onSameObject(c: int): bool = mode(c) == InPlace and comp(c).state != L::Failed

  def stageDue(c: int): bool = and {
    live(c), needsNew(c), staged(c) == 0, not(u.stale.contains(c)),
  }
  // The object of a node that waits for its change is built as its staged
  // object.
  def stageNewDue(c: int): bool = and {
    not(L::s.shutdown), addedByChange(c), u.phase == Preparing, comp(c).awaitsChange, staged(c) == 0,
  }
  // The change is applied for a node that waits for it.
  def releaseDue(c: int): bool = and {
    not(L::s.shutdown), addedByChange(c), u.phase == Applying, L::validApplyChange(c),
  }
  def askDue(c: int): bool = and {
    live(c), changedBy(c), u.phase == Preparing, onSameObject(c), not(u.agreed.contains(c)),
  }
  def updateDue(c: int): bool = and {
    live(c), onSameObject(c), mayApply(c), changedBy(c) implies u.agreed.contains(c),
  }

  // The staged object is the one that the configuration asks for.
  def switchReady(c: int): bool = and {
    live(c), needsNew(c), staged(c) != 0, staged(c) == cfg(c), mayApply(c),
  }
  def stopDue(c: int): bool = switchReady(c) and L::isActive(comp(c).state)
  def swapDue(c: int): bool = switchReady(c) and REST.contains(comp(c).state)

  // The object that a switch of the open change replaced.
  def kept(c: int): bool = and {
    changedBy(c), active(c) == cfg(c), mode(c) == NoUpdate, staged(c) == u.previous.get(c),
  }
  // The new object has started, or the component is at rest and the graph
  // does not start it.
  def switchSettled(c: int): bool = or {
    L::isActive(comp(c).state) and comp(c).ready,
    not(comp(c).object),
    REST.contains(comp(c).state) and not(L::canAutoStart(c)) and not(L::canRetryStart(c)),
  }
  def discardDue(c: int): bool = and {
    not(L::s.shutdown), inGraph(c), staged(c) != 0,
    not(needsNew(c) and staged(c) == cfg(c)), not(addedByChange(c) and staged(c) == cfg(c)),
    not(kept(c)), switchSettled(c),
  }

  // H4: the graph is building the object of the component now, by itself.
  def building(c: int): bool = comp(c).state == L::Creating and not(comp(c).stalled)
  def prepared(c: int): bool =
    if (addedByChange(c)) comp(c).awaitsChange and staged(c) == cfg(c)
    else or {
      mode(c) == NoUpdate and not(building(c)),
      needsNew(c) and staged(c) == cfg(c),
      onSameObject(c) and u.agreed.contains(c),
    }
  def beginApplyDue: bool = u.phase == Preparing and COMPS.forall(c => changedBy(c) implies prepared(c))

  def hasFailure(c: int): bool = comp(c).failure != L::NoFailure

  // The change has no step left for the component, here or in the
  // lifecycle model.
  def applied(c: int): bool = removedByChange(c) or and {
    mode(c) == NoUpdate, comp(c).object implies active(c) == cfg(c),
    addedByChange(c) implies comp(c).object,
    not(L::inProgress(c)), not(L::graphWillAct(c)),
    not(hasFailure(c)) or u.failedBefore.contains(c),
  }
  def endChangeDue: bool = u.phase == Applying and COMPS.forall(c => changedBy(c) implies applied(c))

  // A component fails the open change: its object cannot be stopped, so it
  // cannot get the settings of the change, or it failed after it got them.
  // A component that the change removes does not fail it.
  def failsTheChange(c: int): bool = and {
    changedBy(c), not(removedByChange(c)),
    or {
      mode(c) != NoUpdate and comp(c).stalled,
      u.phase == Applying and mode(c) == NoUpdate and hasFailure(c) and not(u.failedBefore.contains(c)),
    },
  }
  def noticeDue: bool = COMPS.exists(c => failsTheChange(c))

  // The steps that DrasiLib takes before any other step.
  def urgent: bool = seeDue or noticeDue or COMPS.exists(c => swapDue(c))

  // ------------------------------------------------------------------
  // What a host reads
  // ------------------------------------------------------------------

  // The graph has a step to take now, here or in `component_state`.
  val busy: bool = or {
    L::changing,
    urgent,
    COMPS.exists(c => or {
      canAdmit(c), canRetire(c), stageDue(c), stageNewDue(c), releaseDue(c), askDue(c), updateDue(c), stopDue(c),
      discardDue(c),
    }),
    beginApplyDue,
    endChangeDue,
  }
  // An open change has a time limit, so the status is Changing while a
  // change is open.
  val changing: bool = busy or open

  // MAX_REQUESTS is a bound of the model, not of DrasiLib. The stop of a
  // switch and a removal are requests of `component_state` (H1), so the
  // model cannot make one when the bound is used up. This says that the
  // bound holds such a request back now. No instance may come here: a
  // check of whole runs would then say that a change never ends.
  def heldBackByTheBound: bool = and {
    not(L::s.shutdown), L::s.requests >= MAX_REQUESTS, COMPS.exists(c => stopDue(c) or canRetire(c)),
  }
  // The bound of an instance is large enough: it never holds DrasiLib back.
  val theBoundHoldsNothingBack = not(heldBackByTheBound)

  // ------------------------------------------------------------------
  // The steps of `component_state`
  // ------------------------------------------------------------------

  // A `stop` returns for a component of `free`.
  action stopReturnsAmong(free: Set[int]): bool = {
    nondet c = COMPS.oneOf()
    all { free.contains(c), L::stopReturnsOf(c) }
  }

  action lifecycleStepWhere(free: Set[int]): bool = any {
    L::create, L::createAgain, L::autoStart, L::retryStart, L::beginDispose, L::eraseCompletes,
    L::creationReturns, L::creationCleanupReturns, L::creationCleanupFails,
    L::startReturns, L::ranWithoutFailure, L::fails, stopReturnsAmong(free), L::stopFails, L::disposeReturns, L::disposeFails,
  }
  // A request of the host for one component. A request for what is already so
  // (`component_state`, rule P9) changes nothing, so it is left out here.
  action hostRequest: bool = all {
    u.asked < HOST_REQUESTS,
    any {
      all { ALLOWED.contains("start"),
        any { L::requestStart, L::requestStartAgain, L::requestStartDamaged, L::requestStartBlocked, L::requestStartUnbuilt } },
      all { ALLOWED.contains("stop"),
        any { L::requestStop, L::requestStopFailed, L::requestStopBlocked, L::requestStopUnbuilt, L::requestStopDamaged } },
      all { ALLOWED.contains("retry"), any { L::requestCreateAgain, L::requestCleanupAgain } },
    },
  }
  action lifecycleStep = lifecycleStepWhere(COMPS)

  // ------------------------------------------------------------------
  // DrasiLib's requests to the graph: requests of `component_state`, for
  // the component that the plan names.
  // ------------------------------------------------------------------

  // `requestAdd` for `c`, and `requestAddWithChange` for a component that
  // the open change adds.
  action admit = {
    nondet c = COMPS.oneOf()
    all {
      canAdmit(c),
      L::s' = L::after(L::s,
        L::withComponent(c, { ...L::NO_COMPONENT,
          state: L::Pending, toRun: AUTO_START.contains(c), awaitsChange: addedByChange(c) }), Set()),
      u' = if (addedByChange(c)) { ...u, awaited: u.awaited.union(Set(c)) } else u,
    }
  }

  // `requestApplyChange` for `c`.
  action release = {
    nondet c = COMPS.oneOf()
    all {
      releaseDue(c),
      L::s' = L::after(L::s, L::withComponent(c, { ...comp(c), awaitsChange: false }), Set()),
      u' = u,
    }
  }

  // `requestRemove` for `c`.
  action retire = {
    nondet c = COMPS.oneOf()
    all {
      canRetire(c), L::mayRequest,
      L::s' = {
        val x = { ...comp(c), retire: L::Removal }
        L::spendRequest(L::after(L::s,
          L::withComponent(c, if (L::isActive(x.state)) L::stopping(x) else x),
          if (L::isActive(x.state)) Set(L::call(c, L::StopHook, x.state, L::Drain)) else Set()))
      },
      u' = u,
    }
  }

  // The stop of a switch: `requestRestart` for `c`.
  action switchStop = {
    nondet c = COMPS.oneOf()
    all {
      stopDue(c), L::mayRequest,
      L::s' = L::spendRequest(L::after(L::s,
        L::withComponent(c, L::stopping(comp(c))), Set(L::call(c, L::StopHook, comp(c).state, L::Drain)))),
      u' = u,
    }
  }

  // ------------------------------------------------------------------
  // The switch: the one step that `component_state` does not have
  // ------------------------------------------------------------------

  // The node after the staged object became its object: the failure, the
  // damage and the retries of the old object do not belong to the new one.
  def switchedNode(c: int): L::Component =
    { ...comp(c), state: L::Stopped, failure: L::NoFailure, damaged: false, retries: 0, ready: false }

  // H3: the node after a damaged object came back at a put-back. The
  // component is Failed as it was before the change, and the object is never
  // started again (P3).
  def switchedBackToDamaged(c: int): L::Component =
    { ...comp(c), state: L::Failed, failure: L::Terminal, damaged: true, retries: 0, ready: false }
  // The node after the switch of `c`: its staged object is a damaged one
  // that an open change kept, or any other object.
  def nodeAfterSwitch(c: int): L::Component =
    if (u.damagedKept.contains(c)) switchedBackToDamaged(c) else switchedNode(c)

  // The object that a switch replaces is kept as the staged object. In an
  // open change this holds for an object that a failure damaged too (H3).
  // Outside an open change a damaged object is disposed at the switch: it is
  // never started again (P3), and no put-back can ask for it.
  def keptAtSwitch(c: int): int = if (comp(c).damaged and not(changedBy(c))) 0 else active(c)

  // For the checks only: the component gets the settings of the open change.
  def appliedNow(c: int): ForTheChecks =
    if (changedBy(c) and u.phase == Preparing) { ...u.checks, appliedEarly: u.checks.appliedEarly.union(Set(c)) }
    else u.checks

  // The step alone, for the property H1: to an object that can start, or
  // back to a damaged one.
  action lifecycleSwitch = {
    nondet c = COMPS.oneOf()
    nondet damaged = Set(true, false).oneOf()
    all {
      REST.contains(comp(c).state), comp(c).object, comp(c).retire == L::NoRetirement, not(L::s.shutdown),
      L::s' = L::after(L::s, L::withComponent(c, if (damaged) switchedBackToDamaged(c) else switchedNode(c)), Set()),
    }
  }

  action switched = {
    nondet c = COMPS.oneOf()
    all {
      swapDue(c),
      L::s' = L::after(L::s, L::withComponent(c, nodeAfterSwitch(c)), Set()),
      u' = { ...u,
        active: u.active.set(c, staged(c)), staged: u.staged.set(c, keptAtSwitch(c)),
        update: u.update.set(c, NoUpdate),
        agreed: u.agreed.exclude(Set(c)), stale: u.stale.exclude(Set(c)),
        failedBefore: u.failedBefore.exclude(Set(c)),
        damagedKept:
          if (comp(c).damaged and keptAtSwitch(c) != 0) u.damagedKept.union(Set(c)) else u.damagedKept.exclude(Set(c)),
        swaps: u.swaps.union(Set(c)), backs: u.backs.exclude(Set(c)),
        switchedFailed: u.switchedFailed or comp(c).state == L::Failed,
        switchedBack: u.switchedBack or u.backs.contains(c),
        checks: { ...appliedNow(c),
          damagedIn:
            if (u.damagedKept.contains(c)) u.checks.damagedIn.union(Set(c)) else u.checks.damagedIn.exclude(Set(c)) },
      },
    }
  }

  // ------------------------------------------------------------------
  // DrasiLib's own steps: they change no component
  // ------------------------------------------------------------------

  // The previous configuration is put back. A component that was switched
  // is switched back to the object that it had.
  pure def putBack(v: Unit): Unit = { ...v,
    config: v.previous,
    revision: v.revision + 1,
    update: COMPS.mapBy(c => {
      val was = v.previous.get(c)
      if (v.config.get(c) == was) v.update.get(c)
      else if (was == 0 or v.active.get(c) == 0 or v.active.get(c) == was) NoUpdate
      else if (v.staged.get(c) == was) Recreate
      else v.kind
    }),
    agreed: v.agreed.filter(c => v.config.get(c) == v.previous.get(c)),
    stale: v.stale.filter(c => v.config.get(c) == v.previous.get(c)),
    phase: NoChange, previous: NONE, limit: false, kind: NoUpdate, failedBefore: NOBODY,
    putBacks: v.putBacks + 1,
    checks: { ...v.checks, failedUnbuilt: NOBODY, builtAnew: NOBODY, builtLate: NOBODY },
    backs: v.backs.union(COMPS.filter(c => and {
      v.config.get(c) != v.previous.get(c), v.active.get(c) != v.previous.get(c),
      v.staged.get(c) != 0, v.staged.get(c) == v.previous.get(c),
    })),
  }

  pure def refused(v: Unit): Unit = { ...v, refusals: v.refusals + 1 }
  pure val YES_NO: Set[bool] = Set(true, false)

  // A new object is built as the staged object.
  action stage = {
    nondet c = COMPS.oneOf()
    nondet ok = YES_NO.oneOf()
    all {
      stageDue(c) or stageNewDue(c), ok or u.refusals < MAX_REFUSALS,
      L::s' = L::s,
      u' = if (ok) { ...u, staged: u.staged.set(c, cfg(c)) }
        else if (changedBy(c)) putBack(refused(u))
        else refused({ ...u, stale: u.stale.union(Set(c)) }),
    }
  }

  action ask = {
    nondet c = COMPS.oneOf()
    nondet ok = YES_NO.oneOf()
    all {
      askDue(c), ok or u.refusals < MAX_REFUSALS,
      L::s' = L::s,
      u' = if (ok) { ...u, agreed: u.agreed.union(Set(c)) } else putBack(refused(u)),
    }
  }

  action beginApply = all {
    beginApplyDue,
    L::s' = L::s,
    u' = { ...u, phase: Applying, failedBefore: COMPS.filter(c => changedBy(c) and hasFailure(c)),
      checks: { ...u.checks, builtAnew: NOBODY,
        failedUnbuilt: COMPS.filter(c => changedBy(c) and hasFailure(c) and mode(c) == NoUpdate),
        beganDuringABuild: COMPS.filter(c => changedBy(c) and building(c)) } },
  }

  // An update in place. In an all-or-nothing change the object can refuse
  // it.
  action update = {
    nondet c = COMPS.oneOf()
    nondet ok = YES_NO.oneOf()
    all {
      updateDue(c), ok or (changedBy(c) and u.refusals < MAX_REFUSALS),
      L::s' = L::s,
      u' = if (ok) { ...u,
          active: u.active.set(c, cfg(c)), update: u.update.set(c, NoUpdate), agreed: u.agreed.exclude(Set(c)),
          stale: u.stale.exclude(Set(c)), failedBefore: u.failedBefore.exclude(Set(c)),
          checks: appliedNow(c),
        } else putBack(refused(u)),
    }
  }

  // For the checks only: the start of the object of the node is still to come
  // or in progress.
  def startToCome(c: int): bool = comp(c).state == L::Starting or L::canAutoStart(c) or L::canRetryStart(c)

  action discard = {
    nondet c = COMPS.oneOf()
    all { discardDue(c), L::s' = L::s, u' = { ...u, staged: u.staged.set(c, 0),
      damagedKept: u.damagedKept.exclude(Set(c)),
      checks: if (startToCome(c)) { ...u.checks, disposedEarly: u.checks.disposedEarly.union(Set(c)) } else u.checks } }
  }

  action endChange = all {
    endChangeDue,
    L::s' = L::s,
    u' = { ...u, phase: NoChange, previous: NONE, limit: false, kind: NoUpdate, failedBefore: NOBODY, bundles: u.bundles + 1,
      checks: { ...u.checks, failedUnbuilt: NOBODY, builtAnew: NOBODY, builtLate: NOBODY,
        endedFailed: u.checks.builtAnew.filter(c => hasFailure(c)) } },
  }

  action timeLimit = all {
    ALLOWED.contains("limit"), open, u.limit, not(L::s.shutdown),
    L::s' = L::s,
    u' = putBack(u),
  }

  // The host withdraws the open change.
  action withdraw = all {
    ALLOWED.contains("withdraw"), open, not(L::s.shutdown),
    L::s' = L::s,
    u' = { ...putBack(u), withdrawn: true },
  }

  // ------------------------------------------------------------------
  // The host
  // ------------------------------------------------------------------

  pure val BUNDLE: Set[bool] = if (ALLOWED.contains("allOrNothing")) YES_NO else Set(false)

  // An accepted definition. `bundle` says that it is all-or-nothing.
  action apply = {
    nondet target = CONFIGS.oneOf()
    nondet bundle = BUNDLE.oneOf()
    nondet kind = KINDS.oneOf()
    all {
      ALLOWED.contains("apply"), not(L::s.shutdown), not(open), u.changes < MAX_CHANGES, target != u.config,
      not(ALLOWED.contains("membership")) implies COMPS.forall(c => (target.get(c) != 0) == (cfg(c) != 0)),
      COMPS.forall(c => (target.get(c) != 0 and cfg(c) == 0) implies not(inGraph(c))),
      L::s' = L::s,
      u' = { ...u,
        config: target, revision: u.revision + 1, changes: u.changes + 1,
        update: COMPS.mapBy(c =>
          if (target.get(c) == cfg(c)) mode(c)
          else if (active(c) == 0 or target.get(c) == 0 or active(c) == target.get(c)) NoUpdate
          else kind),
        agreed: u.agreed.filter(c => target.get(c) == cfg(c)),
        stale: u.stale.filter(c => target.get(c) == cfg(c)),
        phase: if (bundle) Preparing else NoChange,
        previous: if (bundle) u.config else NONE,
        limit: bundle,
        kind: if (bundle) kind else NoUpdate,
      },
    }
  }

  // A shutdown: `requestShutdown`. The staged objects are disposed.
  action shutdown = all {
    ALLOWED.contains("shutdown"),
    L::requestShutdown,
    u' = { ...u,
      staged: NONE, phase: NoChange, previous: NONE, limit: false, kind: NoUpdate, failedBefore: NOBODY,
      damagedKept: NOBODY,
      closedByShutdown: u.closedByShutdown or open,
      checks: { ...u.checks, failedUnbuilt: NOBODY, builtAnew: NOBODY, builtLate: NOBODY },
    },
  }

  // The steps. A `stop` returns only for a component of `free`: a model
  // that joins this one with the flow of data holds the return of a `stop`
  // back while the component drains.
  action stepWhere(free: Set[int]): bool = any {
    all { seeDue, L::s' = L::s, u' = seen },
    all { not(seeDue), noticeDue, L::s' = L::s, u' = putBack(u) },
    all { not(seeDue), not(noticeDue), switched },
    all { not(urgent), any {
      all { lifecycleStepWhere(free), u' = u.with("checks", { ...u.checks, switchDue: COMPS.filter(c => swapDue(c)) }) },
      all { hostRequest,
        u' = { ...u, asked: u.asked + 1, checks: { ...u.checks, switchDue: COMPS.filter(c => swapDue(c)) } } },
      admit, release, retire, switchStop, stage, ask, beginApply, update, discard, endChange, timeLimit, withdraw,
      apply, shutdown,
    } },
  }
  action step = stepWhere(COMPS)

  // ------------------------------------------------------------------
  // What a model that joins this one with the flow of data reads
  // ------------------------------------------------------------------

  def runs(c: int): bool = comp(c).state == L::Running
  def stops(c: int): bool = comp(c).state == L::Stopping
  def hasObject(c: int): bool = comp(c).object
  // The graph called `stop` with `StopMode::Abort` on the component in the
  // last step of a state.
  def stoppedAtOnce(c: int): bool =
    L::s.calls.exists(k => k.component == c and k.hook == L::StopHook and k.arg == L::Abort)
  def stopHasFailed(c: int): bool = comp(c).state == L::Stopping and comp(c).stalled
  // The component left Stopping in the last step of a state.
  def leftStopping(c: int): bool = L::s.before.get(c) == L::Stopping and comp(c).state != L::Stopping
  // The settings of the object of the node, and of its other object.
  def objects(c: int): (int, int) = (active(c), staged(c))
  // The component is in the graph, and `component_state` lists a cause
  // for which it does not run.
  def hasACause(c: int): bool = inGraph(c) and L::causesOf(c) != Set()
  def nothingNeedsFixing: bool = L::needsFixing == Set()
  def everyVariable = (L::s, u)
  action nothingChanges = all { L::s' = L::s, u' = u }
  // Rule G9 of `graph_flow`: the graph fails a component that is in error in
  // the flow (`mcg`, rule S3). It calls `stop` with `StopMode::Abort`, and
  // the failure is one that the graph does not retry. This is the failure
  // of `component_state` (its action `fails`), with the error of the flow
  // as its cause, so it is none of the failures that an instance counts.
  // Only a model that has the flow takes this step: it is no step of this
  // model.
  action failsForAnErrorOfTheFlow(c: int): bool = all {
    L::s' = L::after(L::s,
      L::withComponent(c, L::stopping({ ...comp(c), failure: L::Terminal })),
      Set(L::call(c, L::StopHook, comp(c).state, L::Abort))),
    u' = u.with("checks", { ...u.checks, switchDue: COMPS.filter(d => swapDue(d)) }),
  }

  // ------------------------------------------------------------------
  // H1: DrasiLib asks only for what the lifecycle model accepts
  // ------------------------------------------------------------------

  action lifecycleOrSwitch = any { L::step, lifecycleSwitch }

  // Each step is a step of `component_state`, or the switch, or it changes
  // no component.
  temporal onlyLifecycleSteps = always(lifecycleOrSwitch.orKeep(L::s))

  // [H2, H3] Every change of a state is in the table of `component_state`.
  // A component at rest becomes Failed only when a put-back gives it its
  // damaged object back.
  val everyChangeOfAStateIsInTheTable = COMPS.forall(c => or {
    L::s.before.get(c) == comp(c).state,
    and {
      L::TRANSITIONS.contains((L::s.before.get(c), comp(c).state)),
      L::failedAtRest(c) implies (comp(c).damaged and u.checks.damagedIn.contains(c)),
    },
  })

  // H2: with the switch, every property of `component_state` holds.
  val lifecycleStillHolds = and {
    everyChangeOfAStateIsInTheTable, L::hooksOnlyWhereValid, L::initializationFailureOnlyFromCreating,
    L::stateMatchesObject, L::stoppedCanStart, L::blockedWaitsForInput, L::activeHasItsInputs,
    L::failureIsShown, L::damagedObjectNeverStarted, L::retiringNeverActive, L::retriesWithinLimit,
    L::savedStateKeptUntilRemoval, L::resourceOutlivesObjects, L::shutdownLeavesNoObject,
    L::nothingToFixRunsWhatItCan, L::everyWaitIsExplained, L::causeIsOwnOrAbsentProducerOrHeldResource,
    L::needsFixingMatchesTheStates, L::startedHasNoCause, L::entryHoldsBackWhatWaits,
    L::fixIsAValidRequest, L::noStartOrStopAfterFailedCreation,
    L::onlyAPendingNodeWaitsForItsChange,
    L::aProducerThatLeavesBlocksItsSubscribers, L::aRemovalThatWaitsIsACauseForItsSubscribers,
    L::noStartOrStopWhileItStops, L::aRequestForWhatIsAlreadySoChangesNothing,
  }

  // ------------------------------------------------------------------
  // What the host is promised
  // ------------------------------------------------------------------

  val atRest: bool = not(changing) and not(L::s.shutdown)

  // H5: when the status is Settled and nothing needs fixing, the graph is
  // as the accepted configuration says: each component of the configuration
  // has its object with the accepted settings, no other component is in the
  // graph, and no staged object is left. (`component_state` adds that each
  // component that is to run then runs.)
  val nothingToFixMeansAsAccepted = (atRest and L::needsFixing == Set() and u.stale == Set()) implies
    COMPS.forall(c =>
      if (cfg(c) == 0) not(inGraph(c)) and staged(c) == 0
      else comp(c).object and active(c) == cfg(c) and staged(c) == 0)

  // H5: when the status is Settled, a component that does not run has a
  // cause in the list of `component_state`, and a component whose object
  // has other settings than the accepted ones has a cause: its new object
  // could not be built, or its object cannot be stopped.
  val everyGapHasACause = atRest implies COMPS.forall(c => and {
    cfg(c) == 0 implies (not(inGraph(c)) or comp(c).stalled),
    (cfg(c) != 0 and comp(c).state != L::Running) implies (inGraph(c) and L::causesOf(c) != Set()),
    (cfg(c) != 0 and comp(c).object and active(c) != cfg(c)) implies (u.stale.contains(c) or comp(c).stalled),
  })

  // U4, rule 50: a component whose new object could not be built keeps its
  // object, with the settings that it had.
  val oldObjectStaysWhenNewCannotBeBuilt =
    seeDue or u.stale.forall(c => comp(c).object and active(c) != cfg(c) and staged(c) != cfg(c))

  // H4, H7: an open change always has a step to take now: DrasiLib applies
  // it or puts it back, and it does not rely on the time limit for that.
  val anOpenChangeNeverRests = open implies (busy or L::s.shutdown)
  val everyOpenChangeHasATimeLimit = open implies u.limit

  // H6: the object of a component that an open change adds is not the
  // object of its node, and is not started, before DrasiLib applies the
  // change.
  val aNewNodeWaitsForItsChange = COMPS.forall(c =>
    (addedByChange(c) and u.phase == Preparing and inGraph(c)) implies (comp(c).awaitsChange and not(comp(c).object)))

  // H6: a node waits only for a change that is open. After a put-back the
  // node is to be removed.
  val noNodeWaitsForAChangeThatEnded = COMPS.forall(c =>
    comp(c).awaitsChange implies (addedByChange(c) or cfg(c) == 0 or L::s.shutdown))

  // H6: the removals of an open change are last: while the change is open,
  // DrasiLib asks for the removal of no component that the change removes,
  // so a put-back erases no data.
  val removalsAreLast = COMPS.forall(c => removedByChange(c) implies comp(c).retire != L::Removal)

  // H3: the object that a switch replaced does not stay: when the status
  // is Settled, a staged object is left only at a component whose object
  // cannot be stopped.
  val noStagedObjectIsLeft = atRest implies COMPS.forall(c => staged(c) != 0 implies comp(c).stalled)

  // U1: after a shutdown no staged object and no open change is left.
  val shutdownLeavesNothingStaged = L::s.shutdown implies (not(open) and COMPS.forall(c => staged(c) == 0))

  // [H2] The return of the stop and the exchange of the two objects are one
  // operation. When the object of a component is at rest and its new object
  // is ready, the graph does not start the old object again.
  val theOldObjectIsNotStartedAgain = u.checks.switchDue.forall(c => not(L::isActive(comp(c).state)))

  // [H3] In an open all-or-nothing change the object that a switch replaced
  // is kept until the change ends, also when a failure had damaged it.
  // (`swaps` is about the whole run, so the check speaks of the first change
  // of a run.)
  val theOldObjectIsKeptWhileTheChangeIsOpen = (open and u.changes == 1) implies
    COMPS.forall(c => (changedBy(c) and u.swaps.contains(c)) implies staged(c) == u.previous.get(c))

  // [H3] The other object is not disposed while the start of the object of
  // the node is still to come or in progress.
  val theOldObjectIsNotDisposedEarly = u.checks.disposedEarly == Set()

  // [H4] DrasiLib prepares the whole bundle before it applies any part of
  // it, and the preparation is isolated from the running graph. While the
  // change is prepared, no component of it is switched or updated in place,
  // and no object that the graph builds by itself has the settings of the
  // change.
  val nothingIsAppliedWhileTheChangeIsPrepared = u.checks.appliedEarly == Set()

  // [H4] DrasiLib does not begin to apply a change while the graph builds
  // the object of a component of it. That object has the settings from
  // before the change, and it is prepared like every other object.
  val noChangeIsAppliedDuringABuild = u.checks.beganDuringABuild == Set()

  // [H4] While a change is prepared, each object of a component that the
  // change does not add has the settings from before the change, or other
  // settings that it had before.
  // (The check speaks of the first change of a run: an object can have the
  // settings of a later change from an earlier definition.)
  val noObjectHasTheSettingsOfAChangeThatIsPrepared = (u.phase == Preparing and u.changes == 1 and not(seeDue)) implies
    COMPS.forall(c => (changedBy(c) and comp(c).object and u.previous.get(c) != 0) implies active(c) != cfg(c))

  // [H4] A component that was failed before DrasiLib began to apply the
  // change, and that did not get the settings of the change since, does not
  // fail the change.
  val anEarlierFailureDoesNotFailTheChange =
    u.checks.failedUnbuilt.forall(c => active(c) != cfg(c) implies not(failsTheChange(c)))

  // [H4] An all-or-nothing change is not applied beside a new failure. A
  // component that the graph built anew with the settings of the change,
  // after DrasiLib began to apply it, has those settings: when DrasiLib ends
  // the change as applied, no such component has a failure.
  val noChangeIsAppliedBesideANewFailure = u.checks.endedFailed == Set()

  // [H3] A damaged object that a put-back gave back to its component is
  // never started again (P3): the component is Failed with its object
  // damaged, as before the change, until the object is replaced.
  val aDamagedObjectThatComesBackIsNeverStarted = seeDue or u.checks.damagedIn.forall(c =>
    comp(c).damaged and Set(L::Failed, L::Disposing).contains(comp(c).state))

  // [H3] Only a staged object is kept as damaged, and only an open change or
  // a put-back that has not switched back yet holds one.
  val onlyAStagedObjectIsKeptDamaged = seeDue or u.damagedKept.forall(c => staged(c) != 0)

  // [H7] A withdrawal puts the open change back. When the change was the
  // first of the run, the configuration is the one of the builder again.
  val aWithdrawalPutsTheChangeBack = u.withdrawn implies and {
    u.putBacks > 0,
    u.changes == 1 implies u.config == FIRST,
  }

  // ------------------------------------------------------------------
  // Things finish
  // ------------------------------------------------------------------

  // Each check here is about a whole run, and not about one state. It holds
  // for every run in which no step that DrasiLib, the graph or a component
  // can take by itself stays untaken for ever. A request of the host, a new
  // definition, a failure of a component and a withdrawal are not such
  // steps, so a run in which nothing more comes from outside counts.
  action ownStepWhere(free: Set[int]): bool = any {
    all { seeDue, L::s' = L::s, u' = seen },
    all { noticeDue, not(seeDue), L::s' = L::s, u' = putBack(u) },
    all { not(noticeDue), not(seeDue), switched },
    all {
      not(urgent),
      any {
        all {
          any {
            L::create, L::createAgain, L::autoStart, L::retryStart, L::beginDispose, L::eraseCompletes,
            L::creationReturns, L::creationCleanupReturns, L::startReturns, L::ranWithoutFailure,
            stopReturnsAmong(free), L::disposeReturns,
          },
          u' = u,
        },
        admit, release, retire, switchStop, stage, ask, beginApply, update, discard, endChange,
      },
    },
  }
  action ownStep = ownStepWhere(COMPS)
  // H7: the time limit of an open change passes.
  action limitPasses = all { not(urgent), timeLimit }

  // [H4, H7] Every open change ends. DrasiLib applies an all-or-nothing
  // change whole, or it puts the change back: at the latest when its time
  // limit passes.
  temporal everyChangeEnds = (weakFair(ownStep, (L::s, u)) and weakFair(limitPasses, (L::s, u))) implies
    always(open implies eventually(not(open)))

  // [H7] DrasiLib does not rely on the time limit. Every open change ends
  // also in a run in which the limit never passes: DrasiLib applies it
  // whole, or a failure puts it back.
  temporal everyChangeEndsWithoutItsLimit = weakFair(ownStep, (L::s, u)) implies
    always(open implies eventually(not(open)))

  // [H5] The graph settles. Whatever the host asked for, the status comes
  // to Settled again.
  temporal theGraphSettles = (weakFair(ownStep, (L::s, u)) and weakFair(limitPasses, (L::s, u))) implies
    always(eventually(not(changing)))

  // Witness: the same without the steps that are taken by themselves.
  temporal theGraphSettlesWithNoStepTaken = always(eventually(not(changing)))

  // Every rule of this model that is about one state, for a model that
  // joins this one with the flow of data.
  val theRulesOfAChangeHold = and {
    lifecycleStillHolds, nothingToFixMeansAsAccepted, everyGapHasACause, oldObjectStaysWhenNewCannotBeBuilt,
    anOpenChangeNeverRests, everyOpenChangeHasATimeLimit, aNewNodeWaitsForItsChange,
    noNodeWaitsForAChangeThatEnded, removalsAreLast, noStagedObjectIsLeft, shutdownLeavesNothingStaged,
    theOldObjectIsNotStartedAgain, theOldObjectIsKeptWhileTheChangeIsOpen, theOldObjectIsNotDisposedEarly,
    nothingIsAppliedWhileTheChangeIsPrepared, noObjectHasTheSettingsOfAChangeThatIsPrepared,
    noChangeIsAppliedDuringABuild,
    anEarlierFailureDoesNotFailTheChange, aWithdrawalPutsTheChangeBack,
    noChangeIsAppliedBesideANewFailure, aDamagedObjectThatComesBackIsNeverStarted, onlyAStagedObjectIsKeptDamaged,
  }

  // ------------------------------------------------------------------
  // Witnesses: expected to be violated
  // ------------------------------------------------------------------

  def allRun: bool = COMPS.forall(c => cfg(c) == 0 or (comp(c).state == L::Running and active(c) == cfg(c)))

  // A later definition is applied and the graph is as it says.
  val witnessNoGraphAsAccepted = not(atRest and u.revision > 1 and u.putBacks == 0 and allRun)
  // A running component is switched to a new object, which runs.
  val witnessNoSwitch = not(atRest and u.swaps != Set() and not(u.switchedFailed) and allRun)
  // A Failed component is switched to a new object, which runs.
  val witnessNoSwitchOfAFailedComponent = not(atRest and u.switchedFailed and allRun)
  // The new object of a best-effort change cannot be built: the old object
  // runs with its settings.
  val witnessNoOldSettingsKept = not(atRest and COMPS.exists(c => u.stale.contains(c) and comp(c).state == L::Running))
  // An all-or-nothing change is open.
  val witnessNoOpenChange = not(open)
  // An all-or-nothing change is applied whole.
  val witnessNoChangeAppliedWhole = not(atRest and u.bundles > 0 and allRun)
  // An all-or-nothing change is put back, and the graph runs the previous
  // configuration.
  val witnessNoPutBack = not(atRest and u.putBacks > 0 and allRun)
  // A put-back switches a component back to the object that it had.
  val witnessNoSwitchBack = not(atRest and u.switchedBack and allRun)
  // After a put-back the object that a component had does not start: the
  // configuration is back, and the component is Failed.
  val witnessNoFailedAfterSwitchBack =
    not(atRest and u.switchedBack and COMPS.exists(c => comp(c).state == L::Failed and active(c) == cfg(c)))
  // A change is put back because an object cannot be stopped.
  val witnessNoPutBackForAStop = not(u.putBacks > 0 and COMPS.exists(c => comp(c).stalled and comp(c).state == L::Stopping))
  // The time limit puts a change back.
  val witnessNoPutBackAtTheLimit = not(u.putBacks > 0 and u.refusals == 0 and L::s.faults == 0)
  // While its producer is switched, a subscriber stays Running: the new
  // object of the producer is not started yet.
  val witnessNoSubscriberRunsThroughTheSwitch =
    not(u.swaps.contains(0) and comp(0).state == L::Stopped and comp(1).state == L::Running)
  // Then it runs behind the new object.
  val witnessNoSubscriberBehindTheNewObject = not(atRest and u.swaps.contains(0) and allRun)
  // A definition removes a component, and the node leaves the graph.
  val witnessNoRemoval = not(atRest and COMPS.exists(c => FIRST.get(c) != 0 and cfg(c) == 0 and not(inGraph(c))))
  // A definition adds a component, which runs.
  val witnessNoAddition = not(atRest and COMPS.exists(c => FIRST.get(c) == 0 and cfg(c) != 0) and allRun)
  // A shutdown ends an open change.
  val witnessNoShutdownOfAnOpenChange = not(u.closedByShutdown)
  // A staged object is left at a component whose object cannot be stopped.
  val witnessNoStagedObjectLeft = not(atRest and COMPS.exists(c => staged(c) != 0))
  // The node of a component that an open change adds waits for its change,
  // with its prepared object as the staged object.
  val witnessNoNodeWaitsForItsChange =
    not(COMPS.exists(c => comp(c).awaitsChange and staged(c) != 0 and staged(c) == cfg(c)))
  // An all-or-nothing change adds a component, and it runs.
  val witnessNoAddedByAWholeChange =
    not(atRest and u.bundles > 0 and COMPS.exists(c => FIRST.get(c) == 0 and cfg(c) != 0) and allRun)
  // A put-back removes the node that waited for the change.
  val witnessNoNewNodeRemovedAtPutBack =
    not(atRest and u.putBacks > 0 and u.awaited != Set() and u.awaited.forall(c => not(inGraph(c)) and cfg(c) == 0))
  // An all-or-nothing change removes a component after the rest is applied.
  val witnessNoRemovalAfterTheChange =
    not(atRest and u.bundles > 0 and COMPS.exists(c => FIRST.get(c) != 0 and cfg(c) == 0 and not(inGraph(c))))
  // The object that a switch replaced is kept while the change is open, and
  // the new object runs.
  val witnessNoOldObjectKept = not(COMPS.exists(c => kept(c) and u.swaps.contains(c) and comp(c).state == L::Running))
  // An all-or-nothing change is applied whole, and a component that it
  // changes was failed before and is failed still.
  val witnessNoChangeAppliedBesideAnEarlierFailure =
    not(atRest and u.bundles > 0 and COMPS.exists(c => cfg(c) != FIRST.get(c) and comp(c).state == L::CreationFailed))
  // An open change keeps an object that a failure damaged.
  val witnessNoDamagedObjectKept = not(open and u.damagedKept != Set())
  // A put-back gives a component its damaged object back, and the component
  // is Failed.
  val witnessNoDamagedObjectComesBack = u.checks.damagedIn == Set()
  // The component goes to Failed directly, from Stopped and from Blocked.
  val witnessNoFailedFromStopped =
    not(COMPS.exists(c => L::failedAtRest(c) and L::s.before.get(c) == L::Stopped))
  val witnessNoFailedFromBlocked =
    not(COMPS.exists(c => L::failedAtRest(c) and L::s.before.get(c) == L::Blocked))
  // While a change is prepared, the graph builds a component of the change
  // by itself, from the settings from before the change, and the object then
  // has its update to take.
  val witnessNoObjectBuiltWhileAChangeIsPrepared =
    not(u.phase == Preparing and COMPS.exists(c => u.checks.builtLate.contains(c) and comp(c).object
      and active(c) == u.previous.get(c) and mode(c) != NoUpdate))
  // An all-or-nothing change adds a component whose producer is not in the
  // graph: the change is applied, and the component is Blocked.
  val witnessNoAddedComponentWaitsAfterItsChange =
    not(atRest and u.bundles > 0 and COMPS.exists(c => u.awaited.contains(c) and comp(c).state == L::Blocked))
  // The host withdraws an open change.
  val witnessNoWithdrawn = not(u.withdrawn)
  // A component that is Failed at rest: a gap with a cause.
  // A component that is Blocked behind a producer that is not in the graph
  // has the settings of a new definition.
  val witnessNoUpdateOfABlockedComponent = not(atRest and u.revision > 1 and u.putBacks == 0
    and COMPS.exists(c => comp(c).state == L::Blocked and active(c) == cfg(c) and cfg(c) != FIRST.get(c)))
  val witnessNoFailedAtRest = not(atRest and COMPS.exists(c => comp(c).state == L::Failed))
}

// check: unit_change_best_effort invariant lifecycleStillHolds holds
// check: unit_change_best_effort invariant nothingToFixMeansAsAccepted holds
// check: unit_change_best_effort invariant everyGapHasACause holds
// check: unit_change_best_effort invariant oldObjectStaysWhenNewCannotBeBuilt holds
// check: unit_change_best_effort invariant anOpenChangeNeverRests holds
// check: unit_change_best_effort invariant noStagedObjectIsLeft holds
// check: unit_change_best_effort invariant shutdownLeavesNothingStaged holds
// check: unit_change_best_effort invariant everyOpenChangeHasATimeLimit holds
// check: unit_change_best_effort invariant aNewNodeWaitsForItsChange holds
// check: unit_change_best_effort invariant noNodeWaitsForAChangeThatEnded holds
// check: unit_change_best_effort invariant removalsAreLast holds
// check: unit_change_best_effort invariant theOldObjectIsNotStartedAgain holds
// check: unit_change_best_effort invariant theOldObjectIsNotDisposedEarly holds
// check: unit_change_best_effort invariant theRulesOfAChangeHold holds
// check: unit_change_best_effort invariant theBoundHoldsNothingBack holds
// check: unit_change_best_effort temporal onlyLifecycleSteps holds
// check: unit_change_best_effort invariant witnessNoGraphAsAccepted violated -- witness
// check: unit_change_best_effort invariant witnessNoSwitch violated -- witness
// check: unit_change_best_effort invariant witnessNoSwitchOfAFailedComponent violated -- witness
// check: unit_change_best_effort invariant witnessNoOldSettingsKept violated -- witness
// check: unit_change_best_effort invariant witnessNoFailedAtRest violated -- witness
// check: unit_change_best_effort temporal everyChangeEnds holds
// check: unit_change_best_effort temporal theGraphSettles holds
module unit_change_best_effort {
  import unit_change(
    N = 2, INPUTS = Set(), AUTO_START = Set(0, 1), RETRY_LIMIT = 1, MAX_REQUESTS = 4, MAX_FAULTS = 1,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("InPlace", "Recreate"),
    ALLOWED = Set("apply"), MAX_CHANGES = 2, MAX_REFUSALS = 1, HOST_REQUESTS = 0
  ).*
}

// check: unit_change_all_or_nothing invariant lifecycleStillHolds holds
// check: unit_change_all_or_nothing invariant nothingToFixMeansAsAccepted holds
// check: unit_change_all_or_nothing invariant everyGapHasACause holds
// check: unit_change_all_or_nothing invariant oldObjectStaysWhenNewCannotBeBuilt holds
// check: unit_change_all_or_nothing invariant anOpenChangeNeverRests holds
// check: unit_change_all_or_nothing invariant noStagedObjectIsLeft holds
// check: unit_change_all_or_nothing invariant shutdownLeavesNothingStaged holds
// check: unit_change_all_or_nothing invariant everyOpenChangeHasATimeLimit holds
// check: unit_change_all_or_nothing invariant aNewNodeWaitsForItsChange holds
// check: unit_change_all_or_nothing invariant noNodeWaitsForAChangeThatEnded holds
// check: unit_change_all_or_nothing invariant removalsAreLast holds
// check: unit_change_all_or_nothing invariant theOldObjectIsKeptWhileTheChangeIsOpen holds
// check: unit_change_all_or_nothing invariant nothingIsAppliedWhileTheChangeIsPrepared holds
// check: unit_change_all_or_nothing invariant anEarlierFailureDoesNotFailTheChange holds
// check: unit_change_all_or_nothing invariant theRulesOfAChangeHold holds
// check: unit_change_all_or_nothing invariant theBoundHoldsNothingBack holds
// check: unit_change_all_or_nothing temporal onlyLifecycleSteps holds
// check: unit_change_all_or_nothing invariant witnessNoGraphAsAccepted violated -- witness
// check: unit_change_all_or_nothing invariant witnessNoOpenChange violated -- witness
// check: unit_change_all_or_nothing invariant witnessNoChangeAppliedWhole violated -- witness
// check: unit_change_all_or_nothing invariant witnessNoPutBack violated -- witness
// check: unit_change_all_or_nothing invariant witnessNoSwitchBack violated -- witness
// check: unit_change_all_or_nothing invariant witnessNoFailedAfterSwitchBack violated -- witness
// check: unit_change_all_or_nothing invariant witnessNoPutBackAtTheLimit violated -- witness
// check: unit_change_all_or_nothing invariant witnessNoOldObjectKept violated -- witness
// check: unit_change_all_or_nothing invariant witnessNoChangeAppliedBesideAnEarlierFailure violated -- witness
// check: unit_change_all_or_nothing invariant witnessNoDamagedObjectKept violated -- witness: a switch of the open change replaces an object that a failure damaged, and the change keeps that object
// check: unit_change_all_or_nothing invariant witnessNoDamagedObjectComesBack violated -- witness: the change is put back, the damaged object is the object of its component again, and the component is Failed
// check: unit_change_all_or_nothing invariant witnessNoFailedFromStopped violated -- witness: the component whose damaged object comes back goes from Stopped to Failed
// check: unit_change_all_or_nothing invariant witnessNoObjectBuiltWhileAChangeIsPrepared violated -- witness: the graph builds a component while its change is prepared, from the settings from before the change
// check: unit_change_all_or_nothing temporal everyChangeEnds holds
// check: unit_change_all_or_nothing temporal theGraphSettles holds
// check: unit_change_all_or_nothing temporal everyChangeEndsWithoutItsLimit holds
// check: unit_change_all_or_nothing temporal theGraphSettlesWithNoStepTaken violated -- witness: a definition is accepted, and then no step is taken
module unit_change_all_or_nothing {
  import unit_change(
    N = 2, INPUTS = Set(), AUTO_START = Set(0, 1), RETRY_LIMIT = 1, MAX_REQUESTS = 4, MAX_FAULTS = 1,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("InPlace", "Recreate"),
    ALLOWED = Set("apply", "allOrNothing", "limit"), MAX_CHANGES = 1, MAX_REFUSALS = 1, HOST_REQUESTS = 0
  ).*
}

// check: unit_change_pipeline invariant lifecycleStillHolds holds
// check: unit_change_pipeline invariant nothingToFixMeansAsAccepted holds
// check: unit_change_pipeline invariant everyGapHasACause holds
// check: unit_change_pipeline invariant oldObjectStaysWhenNewCannotBeBuilt holds
// check: unit_change_pipeline invariant anOpenChangeNeverRests holds
// check: unit_change_pipeline invariant noStagedObjectIsLeft holds
// check: unit_change_pipeline invariant shutdownLeavesNothingStaged holds
// check: unit_change_pipeline invariant everyOpenChangeHasATimeLimit holds
// check: unit_change_pipeline invariant aNewNodeWaitsForItsChange holds
// check: unit_change_pipeline invariant noNodeWaitsForAChangeThatEnded holds
// check: unit_change_pipeline invariant removalsAreLast holds
// check: unit_change_pipeline invariant theOldObjectIsKeptWhileTheChangeIsOpen holds
// check: unit_change_pipeline invariant theRulesOfAChangeHold holds
// check: unit_change_pipeline invariant theBoundHoldsNothingBack holds
// check: unit_change_pipeline temporal onlyLifecycleSteps holds
// check: unit_change_pipeline invariant witnessNoSubscriberRunsThroughTheSwitch violated -- witness
// check: unit_change_pipeline invariant witnessNoSubscriberBehindTheNewObject violated -- witness
// check: unit_change_pipeline invariant witnessNoPutBackForAStop violated -- witness
// check: unit_change_pipeline invariant witnessNoStagedObjectLeft violated -- witness
// check: unit_change_pipeline invariant witnessNoChangeAppliedWhole violated -- witness
// check: unit_change_pipeline invariant witnessNoOldObjectKept violated -- witness
// check: unit_change_pipeline temporal everyChangeEnds holds
// check: unit_change_pipeline temporal theGraphSettles holds
module unit_change_pipeline {
  import unit_change(
    N = 2, INPUTS = Set((0, 1)), AUTO_START = Set(0, 1), RETRY_LIMIT = 1, MAX_REQUESTS = 4, MAX_FAULTS = 2,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing"), MAX_CHANGES = 1, MAX_REFUSALS = 1, HOST_REQUESTS = 0
  ).*
}

// check: unit_change_membership invariant lifecycleStillHolds holds
// check: unit_change_membership invariant nothingToFixMeansAsAccepted holds
// check: unit_change_membership invariant everyGapHasACause holds
// check: unit_change_membership invariant oldObjectStaysWhenNewCannotBeBuilt holds
// check: unit_change_membership invariant anOpenChangeNeverRests holds
// check: unit_change_membership invariant noStagedObjectIsLeft holds
// check: unit_change_membership invariant shutdownLeavesNothingStaged holds
// check: unit_change_membership invariant everyOpenChangeHasATimeLimit holds
// check: unit_change_membership invariant aNewNodeWaitsForItsChange holds
// check: unit_change_membership invariant noNodeWaitsForAChangeThatEnded holds
// check: unit_change_membership invariant removalsAreLast holds
// check: unit_change_membership invariant theRulesOfAChangeHold holds
// check: unit_change_membership invariant theBoundHoldsNothingBack holds
// check: unit_change_membership temporal onlyLifecycleSteps holds
// check: unit_change_membership invariant witnessNoRemoval violated -- witness
// check: unit_change_membership invariant witnessNoAddition violated -- witness
// check: unit_change_membership temporal everyChangeEnds holds
// check: unit_change_membership temporal theGraphSettles holds
module unit_change_membership {
  import unit_change(
    N = 2, INPUTS = Set((0, 1)), AUTO_START = Set(0, 1), RETRY_LIMIT = 1, MAX_REQUESTS = 4, MAX_FAULTS = 1,
    VERSIONS = 1, FIRST = Map(0 -> 1, 1 -> 0), KINDS = Set("InPlace"),
    ALLOWED = Set("apply", "membership", "shutdown"), MAX_CHANGES = 2, MAX_REFUSALS = 0, HOST_REQUESTS = 0
  ).*
}

// check: unit_change_requests invariant lifecycleStillHolds holds
// check: unit_change_requests invariant nothingToFixMeansAsAccepted holds
// check: unit_change_requests invariant everyGapHasACause holds
// check: unit_change_requests invariant oldObjectStaysWhenNewCannotBeBuilt holds
// check: unit_change_requests invariant anOpenChangeNeverRests holds
// check: unit_change_requests invariant noStagedObjectIsLeft holds
// check: unit_change_requests invariant shutdownLeavesNothingStaged holds
// check: unit_change_requests invariant everyOpenChangeHasATimeLimit holds
// check: unit_change_requests invariant aNewNodeWaitsForItsChange holds
// check: unit_change_requests invariant noNodeWaitsForAChangeThatEnded holds
// check: unit_change_requests invariant removalsAreLast holds
// check: unit_change_requests invariant aWithdrawalPutsTheChangeBack holds
// check: unit_change_requests invariant theRulesOfAChangeHold holds
// check: unit_change_requests invariant theBoundHoldsNothingBack holds
// check: unit_change_requests temporal onlyLifecycleSteps holds
// check: unit_change_requests invariant witnessNoShutdownOfAnOpenChange violated -- witness
// check: unit_change_requests invariant witnessNoWithdrawn violated -- witness
// check: unit_change_requests invariant witnessNoPutBack violated -- witness
// check: unit_change_requests invariant witnessNoChangeAppliedWhole violated -- witness
// check: unit_change_requests temporal everyChangeEnds holds
// check: unit_change_requests temporal theGraphSettles holds
module unit_change_requests {
  import unit_change(
    N = 2, INPUTS = Set(), AUTO_START = Set(0, 1), RETRY_LIMIT = 1, MAX_REQUESTS = 7, MAX_FAULTS = 1,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing", "withdraw", "start", "stop", "retry", "shutdown"), MAX_CHANGES = 1, MAX_REFUSALS = 1, HOST_REQUESTS = 3
  ).*
}

// An all-or-nothing change that adds `big-orders` behind `orders`, removes
// `orders`, or does both, and its time limit can pass.
// check: unit_change_whole_membership invariant lifecycleStillHolds holds
// check: unit_change_whole_membership invariant nothingToFixMeansAsAccepted holds
// check: unit_change_whole_membership invariant everyGapHasACause holds
// check: unit_change_whole_membership invariant oldObjectStaysWhenNewCannotBeBuilt holds
// check: unit_change_whole_membership invariant anOpenChangeNeverRests holds
// check: unit_change_whole_membership invariant noStagedObjectIsLeft holds
// check: unit_change_whole_membership invariant shutdownLeavesNothingStaged holds
// check: unit_change_whole_membership invariant everyOpenChangeHasATimeLimit holds
// check: unit_change_whole_membership invariant aNewNodeWaitsForItsChange holds
// check: unit_change_whole_membership invariant noNodeWaitsForAChangeThatEnded holds
// check: unit_change_whole_membership invariant removalsAreLast holds
// check: unit_change_whole_membership invariant theRulesOfAChangeHold holds
// check: unit_change_whole_membership invariant theBoundHoldsNothingBack holds
// check: unit_change_whole_membership temporal everyChangeEndsWithoutItsLimit holds
// check: unit_change_whole_membership temporal onlyLifecycleSteps holds
// check: unit_change_whole_membership invariant witnessNoNodeWaitsForItsChange violated -- witness
// check: unit_change_whole_membership invariant witnessNoAddedByAWholeChange violated -- witness
// check: unit_change_whole_membership invariant witnessNoNewNodeRemovedAtPutBack violated -- witness
// check: unit_change_whole_membership invariant witnessNoRemovalAfterTheChange violated -- witness
// check: unit_change_whole_membership invariant witnessNoPutBackAtTheLimit violated -- witness
// check: unit_change_whole_membership temporal everyChangeEnds holds
// check: unit_change_whole_membership temporal theGraphSettles holds
module unit_change_whole_membership {
  import unit_change(
    N = 2, INPUTS = Set((0, 1)), AUTO_START = Set(0, 1), RETRY_LIMIT = 1, MAX_REQUESTS = 4, MAX_FAULTS = 1,
    VERSIONS = 1, FIRST = Map(0 -> 1, 1 -> 0), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing", "membership", "limit"), MAX_CHANGES = 1, MAX_REFUSALS = 1, HOST_REQUESTS = 0
  ).*
}

// `big-orders` (1) reads `orders` (0), and `orders` is not in the graph, so
// `big-orders` is Blocked. The host gives one definition with new settings
// for `big-orders`, best effort or all-or-nothing. The change ends: a
// component that cannot start does not hold it open.
// check: unit_change_blocked invariant theRulesOfAChangeHold holds
// check: unit_change_blocked invariant theBoundHoldsNothingBack holds
// check: unit_change_blocked temporal everyChangeEndsWithoutItsLimit holds
// check: unit_change_blocked temporal onlyLifecycleSteps holds
// check: unit_change_blocked temporal everyChangeEnds holds
// check: unit_change_blocked temporal theGraphSettles holds
// check: unit_change_blocked invariant witnessNoUpdateOfABlockedComponent violated -- witness: `big-orders` is Blocked and has the new settings
// check: unit_change_blocked invariant witnessNoOpenChange violated -- witness
module unit_change_blocked {
  import unit_change(
    N = 2, INPUTS = Set((0, 1)), AUTO_START = Set(0, 1), RETRY_LIMIT = 1, MAX_REQUESTS = 4, MAX_FAULTS = 1,
    VERSIONS = 2, FIRST = Map(0 -> 0, 1 -> 1), KINDS = Set("InPlace", "Recreate"),
    ALLOWED = Set("apply", "allOrNothing", "limit"), MAX_CHANGES = 1, MAX_REFUSALS = 1, HOST_REQUESTS = 0
  ).*
}

// `big-orders` (1) reads `orders` (0), and neither is in the graph. The
// host gives one all-or-nothing definition that adds `big-orders`, `orders`
// or both. A change that adds only `big-orders` ends as applied: the
// component is built, it is Blocked, and it waits for `orders` like any
// component whose producer is not in the graph.
// check: unit_change_added_waits invariant theRulesOfAChangeHold holds
// check: unit_change_added_waits invariant theBoundHoldsNothingBack holds
// check: unit_change_added_waits temporal everyChangeEndsWithoutItsLimit holds
// check: unit_change_added_waits temporal onlyLifecycleSteps holds
// check: unit_change_added_waits temporal everyChangeEnds holds
// check: unit_change_added_waits temporal theGraphSettles holds
// check: unit_change_added_waits invariant witnessNoAddedComponentWaitsAfterItsChange violated -- witness: the change that adds `big-orders` is applied, and `big-orders` is Blocked
// check: unit_change_added_waits invariant witnessNoAddedByAWholeChange violated -- witness: the change adds both, and both run
module unit_change_added_waits {
  import unit_change(
    N = 2, INPUTS = Set((0, 1)), AUTO_START = Set(0, 1), RETRY_LIMIT = 1, MAX_REQUESTS = 4, MAX_FAULTS = 1,
    VERSIONS = 1, FIRST = Map(0 -> 0, 1 -> 0), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing", "membership", "limit"), MAX_CHANGES = 1, MAX_REFUSALS = 1, HOST_REQUESTS = 0
  ).*
}

// `big-orders` (1) reads `orders` (0). `big-orders` fails and its object is
// damaged. A first definition removes `orders`. An all-or-nothing change then
// gives `big-orders` a new object, which is Blocked, and its time limit puts
// the change back: the damaged object comes back, and `big-orders` goes from
// Blocked to Failed. Each of the two changes can be applied to both components
// and put back, with a stop of each component each time: 8 requests.
// check: unit_change_damaged_blocked invariant theRulesOfAChangeHold holds
// check: unit_change_damaged_blocked invariant theBoundHoldsNothingBack holds
// check: unit_change_damaged_blocked invariant witnessNoFailedFromBlocked violated -- witness: the component whose damaged object comes back goes from Blocked to Failed
module unit_change_damaged_blocked {
  import unit_change(
    N = 2, INPUTS = Set((0, 1)), AUTO_START = Set(0, 1), RETRY_LIMIT = 0, MAX_REQUESTS = 8, MAX_FAULTS = 1,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing", "membership", "limit"), MAX_CHANGES = 2, MAX_REFUSALS = 0, HOST_REQUESTS = 0
  ).*
}
