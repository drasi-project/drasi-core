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
//   object and a put-back change nothing in a component. Each definition says
//   how its change stops components, drain-then-stop or stop
//   (`component_state`, rule P5), and every stop that DrasiLib asks for because
//   of the change is in that way: for a switch, for a removal, and when the
//   change is put back.
// - H2. The switch. DrasiLib stops the active object if it is started (a
//   restart of `component_state`). When the object is at rest (Stopped,
//   Blocked or Failed), the staged object becomes the object of the node,
//   and the graph starts it as it starts any component that is to run. The
//   return of the stop and the exchange of the two objects are one
//   operation of the node: the graph does not start the old object again
//   in between. A switch waits as long as components finish their work for a
//   removal (H6), and a component that is at rest then stays at rest. The
//   switch is the one step that `component_state` does not have: it makes a
//   new object the object of a node without the states Disposing, Pending and
//   Creating. It adds no state and no transition: a Failed component goes to
//   Stopped or Blocked, and a component whose damaged object comes back at a
//   put-back (H3) goes from Stopped or Blocked to Failed directly. The table
//   has both. With this step every property of `component_state` still holds,
//   but one that speaks of that model alone (`onlyAChangeOfAHostFailsAtRest`):
//   here a component at rest becomes Failed only when its damaged object comes
//   back. A subscriber of the component stays as it is through the switch, as
//   through any stop and start of its producer.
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
// - H4. An all-or-nothing change. It is open from its acceptance on, and so its
//   time limit runs (H7). DrasiLib prepares the bundle (staged objects, and a
//   question to each object that gets its update in place). The preparation is
//   isolated from the running graph: nothing of the change reaches a component
//   before DrasiLib applies it. A component that is in the graph and is not built
//   yet is a part of the running graph: while the change is prepared, the graph
//   builds it from the settings from before the change. DrasiLib begins to apply
//   the change only when no such build is in progress, when each component of the
//   definition before it is in the graph, and when the graph has begun to build
//   again what an earlier put-back asks for. It does not wait for that when a
//   clean-up has failed first and waits for a person. DrasiLib then applies the
//   bundle, and puts it back when a part fails: a staged object that cannot be
//   built, an object that says no or refuses, an object that cannot be stopped,
//   and a failure of a component after it got the settings of the change. A component
//   that was Failed before DrasiLib began to apply the change does not fail it,
//   unless the graph then builds it anew with the settings of the change and it
//   fails again. A
//   component that could not be built before is built when DrasiLib applies
//   the change, with the settings of the change, and a failure of it then
//   puts the change back. A put-back switches each component back to the
//   object that it had, and a component whose object was not kept gets its
//   previous settings as it gets any settings. That object can fail to
//   start: the configuration is back, and the component is Failed. A
//   component that could not be built before the change is built again with
//   its settings from before, when DrasiLib had begun to apply the change: an
//   object that it got with the settings of the change is stopped and
//   disposed first. A put-back before that leaves it as it was. A component
//   that the change adds and that waits for a producer that is not in the
//   graph does not keep the change open: the change ends as applied, and the
//   component is Blocked.
// - H5. What the host reads. The status is Changing while a component of
//   `component_state` has a step in progress or the graph has a step to
//   take, here or there, or a change is open. When it is Settled, each component that is not as
//   the accepted configuration says has a cause: the list of
//   `component_state`, or a new object that cannot be built.
// - H6. A component that an all-or-nothing change adds or removes. The
//   node of a new component is added at once, or as soon as no component after
//   it works for a removal, and it waits for its change (`component_state`,
//   `requestAddWithChange`): it is Pending, and the graph does not build its
//   object. DrasiLib builds the object as the staged object of the node in the
//   prepare step. When DrasiLib applies
//   the change, the graph takes that object as the object of the node, in
//   the state Creating, and starts it. If the change is put back, the node
//   is removed. The removals of the change are last: DrasiLib asks for
//   them when the change has ended, so a put-back erases no data.
//   DrasiLib asks for the removals that are due in one request
//   (`component_state`, `requestRemoveTogether`), in every change. So each of
//   them is leaving from that step on, and with drain-then-stop they finish
//   from the producers to the components after them: a component that goes, or
//   that stays and takes input from several that go, still gets what each of
//   them sends (`component_state`, rule P5). With stop no one waits for another.
//   As long as a component works for a removal with drain-then-stop
//   (`component_state`, rule P5), DrasiLib begins no switch of it or of a
//   component before it, has none of them built again (H4) and adds none before
//   it, and the graph takes no object of one that it has built. That holds for
//   the rest of the same change and for a later one, whatever the later one says
//   about stopping. So when a definition removes `big-orders` and gives `email`
//   other settings, `big-orders` finishes first. `email` gets all its results
//   and is Blocked, and then it gets its new object. A switch that has begun
//   goes on: when `orders` has stopped for its new object, it gets it, and
//   `big-orders` finishes for its removal only when `orders` works again or has
//   failed. A removal holds nothing else back: a switch at any other place goes
//   on, and so does every switch when the clean-up of the removal has failed for
//   good and waits for a retry.
// - H7. The end of an open change. Every all-or-nothing change has a time
//   limit, and the host can withdraw an open change. Both put it back.
//   The status is Changing while a change is open. DrasiLib does not rely
//   on the limit: an open change always has a step to take now.
//
// DrasiLib has the plan of an update as what the update loses (`UpdatePlan`,
// lib/src/management/updates.rs; lib/AGENTS.md, "The type says what a change
// loses"). With nothing lost it is `InPlace` here, and with the object or
// the data lost it is `Recreate`. DrasiLib carries a change out in
// lib/src/graph/engine/controller: `reconcile/` plans and commits it,
// `staged.rs` builds and disposes the second object of a node, `switch.rs`
// exchanges the two (H2, H3), and `open_change.rs` has the all-or-nothing
// change (H4, H6, H7). The headers of the two models list where DrasiLib
// differs from the design. The header of `component_state.qnt` also says how
// the drains and the `stop` hooks of a change in the code map to the one
// `stop` here (H1, H6). That is for a component that is removed, or whose
// object is replaced while the change is carried out. One that gets its new
// object beside the old one goes from Running to Stopping directly and drains
// there, or stops at once when its change says so, as here (`begins_to_stop`,
// controller/switch.rs). What that header says of an update during a removal,
// under rule P5, is about rule H6 too. Read in the code on 2027-01-01.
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
  // How a change can stop components: `Drain` (drain-then-stop), `Abort` (stop).
  const WAYS: Set[str]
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
  // (requests for one component) and "shutdown". Three words leave something out,
  // so that an instance stays small: "whileAllRun" (the first definition of the
  // host comes when every component runs), "removeAndSwitch" (each definition
  // removes a component and gives another one new settings) and "oneAtATime"
  // (each definition changes one component).
  const ALLOWED: Set[str]
  const MAX_CHANGES: int
  const MAX_REFUSALS: int
  // How many requests for one component the host makes ("start", "stop",
  // "retry").
  const HOST_REQUESTS: int

  import component_state(
    N = N, INPUTS = INPUTS, MISFITS = Set(), USES = Set(), AUTO_START = AUTO_START,
    RETRY_LIMIT = RETRY_LIMIT, WAYS = WAYS, MAX_REQUESTS = MAX_REQUESTS, MAX_FAULTS = MAX_FAULTS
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
    // take when DrasiLib began to apply the change, until the graph builds them
    // with the settings of the change.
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
    // The components that could not be built before the last change that was
    // applied whole, and that had no object when DrasiLib ended that change.
    endedUnbuilt: Set[int],
    // The components of the all-or-nothing change that could not be built when
    // the change was accepted, as long as nobody has asked for anything since
    // that could build them. The graph does not try them again by itself.
    leftFailed: Set[int],
    // The components that a put-back is to build again, until the graph begins
    // to build them, and then the same components.
    toBuildAgain: Set[int],
    builtAgain: Set[int],
    // The components that a definition has added again after an earlier one had
    // removed them.
    addedAgain: Set[int],
    // The components for which DrasiLib's note of what could not be built was
    // wrong when it began to apply a change.
    wronglyNoted: Set[int],
    // The components to which a change gave settings, and that were not in the
    // graph when DrasiLib ended the change as applied.
    endedAbsent: Set[int],
    // For each component, how the last definition that changed it said that it
    // stops components, and the components that DrasiLib has stopped in another
    // way.
    said: int -> str,
    stoppedOtherwise: Set[int],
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
    // H1: how the last definition that changed a component stops it. A put-back
    // leaves this as it is, so it stops in the way of its change.
    way: int -> str,
    // The all-or-nothing change that is open.
    phase: Phase,
    previous: Config,
    limit: bool,
    kind: UpdateMode,
    // The components of the open change that had a failure on record when
    // DrasiLib began to apply it.
    failedBefore: Set[int],
    // H4: the components of the open change that could not be built when
    // DrasiLib began to apply it.
    notBuilt: Set[int],
    // H4, after a put-back: the settings of the change that was put back, for
    // each component that is to be built again with its settings from before
    // it, until DrasiLib has asked the graph for that. 0 for every other.
    undone: Config,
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
      agreed: NOBODY, stale: NOBODY, way: COMPS.mapBy(_ => L::Drain), phase: NoChange, previous: NONE, limit: false, kind: NoUpdate,
      failedBefore: NOBODY, notBuilt: NOBODY, undone: NONE, damagedKept: NOBODY, changes: 0, refusals: 0, asked: 0, putBacks: 0, bundles: 0,
      swaps: NOBODY, backs: NOBODY, switchedFailed: false, switchedBack: false, closedByShutdown: false,
      withdrawn: false, awaited: NOBODY,
      checks: { switchDue: NOBODY, disposedEarly: NOBODY, appliedEarly: NOBODY, failedUnbuilt: NOBODY, builtAnew: NOBODY, endedFailed: NOBODY, damagedIn: NOBODY, builtLate: NOBODY, beganDuringABuild: NOBODY,
        endedUnbuilt: NOBODY, leftFailed: NOBODY, toBuildAgain: NOBODY, builtAgain: NOBODY,
        addedAgain: NOBODY, wronglyNoted: NOBODY, endedAbsent: NOBODY, said: COMPS.mapBy(_ => L::Drain), stoppedOtherwise: NOBODY },
    },
  }

  // ------------------------------------------------------------------
  // What DrasiLib knows of the objects
  // ------------------------------------------------------------------

  // H4: the settings of an object that the graph builds by itself. The
  // preparation of an open change is isolated from the running graph: while
  // the change is prepared, the graph builds a component from the settings
  // from before the change. An object that the graph was building when a
  // change was put back has the settings of that change.
  def builtWith(c: int): int =
    if (u.undone.get(c) != 0) u.undone.get(c)
    else if (u.phase == Preparing and changedBy(c) and u.previous.get(c) != 0) u.previous.get(c)
    else cfg(c)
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
  // graph has no staged object. A component that the graph builds anew after
  // DrasiLib began to apply the open change gets the settings of the change:
  // from then on a failure of it is no longer a failure from before the
  // change.
  def seen: Unit = { ...u,
    active: COMPS.mapBy(c => if (not(comp(c).object)) 0 else if (active(c) != 0) active(c) else builtWith(c)),
    staged: COMPS.mapBy(c => seenStaged(c)),
    update: COMPS.mapBy(c =>
      if (comp(c).object == (active(c) != 0)) mode(c)
      else if (u.undone.get(c) != 0) NoUpdate
      else if (newlyBuilt(c) and cfg(c) != 0 and builtWith(c) != cfg(c)) u.kind
      else NoUpdate),
    agreed: u.agreed.filter(c => comp(c).object == (active(c) != 0)),
    stale: u.stale.filter(c => comp(c).object == (active(c) != 0)),
    failedBefore: u.failedBefore.filter(c => not(builtForTheChange(c))),
    damagedKept: u.damagedKept.filter(c => seenStaged(c) != 0),
    checks: { ...u.checks,
      failedUnbuilt: u.checks.failedUnbuilt.filter(c => not(builtForTheChange(c))),
      toBuildAgain: u.checks.toBuildAgain.filter(c => not(beginsAgain(c))),
      builtAgain: u.checks.builtAgain.union(u.checks.toBuildAgain.filter(c => beginsAgain(c))),
      builtAnew: u.checks.builtAnew.union(
        if (u.phase == Applying) COMPS.filter(c => changedBy(c) and not(removedByChange(c)) and newlyBuilt(c))
        else NOBODY),
      appliedEarly: u.checks.appliedEarly.union(COMPS.filter(c => and {
        u.phase == Preparing, changedBy(c), newlyBuilt(c), cfg(c) != 0, u.undone.get(c) == 0, builtWith(c) == cfg(c),
      })),
      damagedIn: u.checks.damagedIn.filter(c => comp(c).object),
      builtLate: u.checks.builtLate.union(
        if (u.phase == Preparing) COMPS.filter(c => changedBy(c) and newlyBuilt(c)) else NOBODY) },
  }
  def seeDue: bool = seen != u
  // H4: the graph builds the component, and DrasiLib applies the change: no
  // build was in progress when it began, so this one has the settings of the
  // change.
  def builtForTheChange(c: int): bool = u.phase == Applying and building(c)
  // H4: the graph builds the component with its settings from before the
  // change that was put back.
  def beginsAgain(c: int): bool = building(c) and u.undone.get(c) == 0

  // ------------------------------------------------------------------
  // The plan
  // ------------------------------------------------------------------

  // A component of the configuration is not in the graph. It is added when no
  // component after it works for a removal (H6).
  def isToBeAdded(c: int): bool = not(L::s.shutdown) and cfg(c) != 0 and L::validAdd(c)
  def canAdmit(c: int): bool = isToBeAdded(c) and not(waitsForARemoval(c))
  // The component goes: no definition has it any more, and it is in the graph.
  // The removals of an open change are last: they are due when it has ended.
  def goes(c: int): bool = cfg(c) == 0 and not(removedByChange(c)) and inGraph(c)
  def canRetire(c: int): bool = not(L::s.shutdown) and goes(c) and comp(c).retire != L::Removal
  // H6: the component works for a removal with drain-then-stop
  // (`component_state`, rule P5), or it will when DrasiLib has asked for the
  // removal: it goes, or it takes input from one that goes and is started. The
  // way that counts is the one of the change that removes.
  def isDueToLeave(c: int): bool = canRetire(c) and u.way.get(c) == L::Drain
  def worksForARemoval(c: int): bool = or {
    L::worksForARemoval(L::s.components, c), isDueToLeave(c),
    L::isActive(comp(c).state) and L::producersOf(c).exists(p => isDueToLeave(p)),
  }
  // H6: the component works for a removal, or one after it does. Meanwhile
  // DrasiLib does not stop it for a switch, exchanges no object of it, does not
  // add it, and does not have it built again. Any other component does not wait.
  def waitsForARemoval(c: int): bool =
    COMPS.exists(d => (d == c or L::UPSTREAM.contains((c, d))) and worksForARemoval(d))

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
  def restsForItsSwitch(c: int): bool = switchReady(c) and REST.contains(comp(c).state)
  def stopDue(c: int): bool = switchReady(c) and L::isActive(comp(c).state) and not(waitsForARemoval(c))
  // H6: an exchange that has begun goes on. The graph has stopped the component
  // for it and starts it again, and a component after it waits for that.
  def swapDue(c: int): bool = restsForItsSwitch(c) and (L::canAutoStart(c) or not(waitsForARemoval(c)))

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

  // H4: the component could not be built before a change, and DrasiLib has to
  // ask the graph to create it again: with the settings of the change when it
  // begins to apply it, and with the settings from before when it has put it
  // back. It does not ask while a component after it works for a removal (H6).
  def isToBeCreated(c: int): bool = and {
    not(L::s.shutdown), L::validCreateAgain(c),
    u.undone.get(c) != 0 or (u.phase == Applying and u.notBuilt.contains(c) and u.failedBefore.contains(c)),
  }
  def createDue(c: int): bool = isToBeCreated(c) and not(waitsForARemoval(c))
  // H4, after a put-back: such a component got an object with the settings of
  // the change. That object goes, and the graph then builds the component. An
  // object whose clean-up failed stays until a retry. It waits for a removal as
  // a switch does (H6).
  def replaceDue(c: int): bool = and {
    not(L::s.shutdown), u.undone.get(c) != 0, L::WITH_OBJECT.contains(comp(c).state), not(comp(c).stalled),
    comp(c).retire == L::NoRetirement, L::canAutoStart(c) or not(waitsForARemoval(c)),
  }

  // H2, H4: the component is at rest, and it is to get another object: by its
  // switch, or by the build after a put-back. The graph does not start it with
  // the object that it has.
  def waitsForAnotherObject(c: int): bool =
    restsForItsSwitch(c) or (u.undone.get(c) != 0 and REST.contains(comp(c).state))

  // For the checks only, H4: a put-back has the component built again.
  def wasBuiltAgain(c: int): bool = u.checks.toBuildAgain.contains(c) or u.checks.builtAgain.contains(c)

  // H4: the graph is building the object of the component now, by itself.
  def building(c: int): bool = comp(c).state == L::Creating and not(comp(c).stalled)
  def prepared(c: int): bool =
    if (addedByChange(c)) comp(c).awaitsChange and staged(c) == cfg(c)
    else or {
      mode(c) == NoUpdate and not(building(c)),
      needsNew(c) and staged(c) == cfg(c),
      onSameObject(c) and u.agreed.contains(c),
    }
  // H4: each component of the definition before the open change is in the graph,
  // the graph has begun to build again what an earlier put-back asks for, unless
  // that waits for a person, and each part of the change is prepared.
  def beginApplyDue: bool = u.phase == Preparing and COMPS.forall(c =>
    not(isToBeAdded(c)) and (changedBy(c) implies ((u.undone.get(c) == 0 or comp(c).stalled) and prepared(c))))

  def hasFailure(c: int): bool = comp(c).failure != L::NoFailure

  // The change has no step left for the component, here or in the
  // lifecycle model.
  def applied(c: int): bool = removedByChange(c) or and {
    mode(c) == NoUpdate, comp(c).object implies active(c) == cfg(c),
    addedByChange(c) implies comp(c).object,
    not(isToBeCreated(c)), not(L::inProgress(c)), not(L::graphWillAct(c)),
    not(hasFailure(c)) or u.failedBefore.contains(c),
  }
  def endChangeDue: bool = u.phase == Applying and COMPS.forall(c => changedBy(c) implies applied(c))

  // A component fails the open change: its object cannot be stopped, so it
  // cannot get the settings of the change, or it failed after it got them.
  // A component that the change removes does not fail it.
  def failsTheChange(c: int): bool = and {
    changedBy(c), not(removedByChange(c)),
    or {
      (mode(c) != NoUpdate or (u.undone.get(c) != 0 and comp(c).object)) and comp(c).stalled,
      u.phase == Applying and mode(c) == NoUpdate and hasFailure(c) and not(u.failedBefore.contains(c)),
    },
  }
  def noticeDue: bool = COMPS.exists(c => failsTheChange(c))

  // The steps that DrasiLib takes before any other step.
  def urgent: bool = seeDue or noticeDue or COMPS.exists(c => swapDue(c) or createDue(c) or replaceDue(c))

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
  // switch, a removal and a build of H4 are requests of `component_state`
  // (H1), so the model cannot make one when the bound is used up. This says
  // that the bound holds such a request back now. No instance may come here: a
  // check of whole runs would then say that a change never ends.
  def heldBackByTheBound: bool = and {
    not(L::s.shutdown), L::s.requests >= MAX_REQUESTS,
    COMPS.exists(c => stopDue(c) or canRetire(c) or createDue(c) or replaceDue(c)),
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

  // The graph starts a component by itself.
  action graphStarts: bool = {
    nondet c = COMPS.oneOf()
    all { not(waitsForAnotherObject(c)), any { L::autoStartOf(c), L::retryStartOf(c) } }
  }

  action lifecycleStepWhere(free: Set[int]): bool = any {
    L::create, L::createAgain, graphStarts, L::beginDispose, L::eraseCompletes,
    L::creationReturns, L::creationCleanupReturns, L::creationCleanupFails,
    L::startReturns, L::ranWithoutFailure, L::fails, stopReturnsAmong(free), L::stopFails, L::disposeReturns, L::disposeFails,
  }
  // A request of the host for one component. A request for what is already so
  // (`component_state`, rule P9) changes nothing, so it is left out here. A
  // start of a component that waits for its switch comes after that switch. It
  // holds back the start of no other component.
  action hostRequest: bool = all {
    u.asked < HOST_REQUESTS,
    any {
      {
        nondet c = COMPS.oneOf()
        all { ALLOWED.contains("start"), not(waitsForAnotherObject(c)), L::requestAnyStartOf(c) }
      },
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
      L::s' = L::judgedUpdate(L::s, Set(c), L::after(L::s,
        L::withComponent(c, { ...L::NO_COMPONENT,
          state: L::Pending, toRun: AUTO_START.contains(c), awaitsChange: addedByChange(c) }), Set())),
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

  // For the checks only, H1: DrasiLib's record after a step in which it has the
  // graph stop the components `which` in the way `way`. Each of them is to stop
  // in the way of the last definition that changed it.
  def judgedWay(which: Set[int], way: str, after: Unit): Unit =
    { ...after, checks: { ...after.checks,
      stoppedOtherwise: after.checks.stoppedOtherwise.union(which.filter(c => u.checks.said.get(c) != way)) } }

  // `requestRemove`, or `requestRemoveTogether`: one request for every component
  // whose removal is due, in the way of its change.
  action retire = {
    nondet way = WAYS.oneOf()
    val which = COMPS.filter(c => canRetire(c) and u.way.get(c) == way)
    all {
      which != NOBODY, L::mayRequest,
      L::s' = L::judgedStops(L::s, L::mustStopWith(L::s, which, way), way, L::removed(L::s, which, way)),
      u' = judgedWay(which, way, u),
    }
  }

  // The stop of a switch: `requestRestart` for `c`, in the way of its change.
  action switchStop = {
    nondet c = COMPS.oneOf()
    all {
      stopDue(c), L::mayRequest,
      L::s' = L::judgedUpdate(L::s, Set(c),
        L::judgedStops(L::s, Set(c), u.way.get(c), L::stoppedByAChange(L::s, L::s.components, Set(c), u.way.get(c)))),
      u' = judgedWay(Set(c), u.way.get(c), u),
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

  // For the checks only, H6: an object is exchanged or goes. It may do so in
  // front of a removal when the graph had stopped the component for that and was
  // to start it again.
  def judgedAtRest(c: int, result: L::State): L::State =
    if (comp(c).state == L::Stopped and comp(c).toRun) result else L::judgedUpdate(L::s, Set(c), result)

  action switched = {
    nondet c = COMPS.oneOf()
    all {
      swapDue(c),
      L::s' = judgedAtRest(c, L::after(L::s, L::withComponent(c, nodeAfterSwitch(c)), Set())),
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
  // is switched back to the object that it had. A component that could not be
  // built before the change is built again (`buildAgain`).
  pure def putBack(v: Unit): Unit = { ...v,
    config: v.previous,
    revision: v.revision + 1,
    update: COMPS.mapBy(c => {
      val was = v.previous.get(c)
      if (v.config.get(c) == was) v.update.get(c)
      else if (v.notBuilt.contains(c)) NoUpdate
      else if (was == 0 or v.active.get(c) == 0 or v.active.get(c) == was) NoUpdate
      else if (v.staged.get(c) == was) Recreate
      else v.kind
    }),
    agreed: v.agreed.filter(c => v.config.get(c) == v.previous.get(c)),
    stale: v.stale.filter(c => v.config.get(c) == v.previous.get(c)),
    phase: NoChange, previous: NONE, limit: false, kind: NoUpdate, failedBefore: NOBODY, notBuilt: NOBODY,
    undone: COMPS.mapBy(c => if (v.notBuilt.contains(c)) v.config.get(c) else v.undone.get(c)),
    putBacks: v.putBacks + 1,
    checks: { ...v.checks, failedUnbuilt: NOBODY, builtAnew: NOBODY, builtLate: NOBODY,
      toBuildAgain: v.checks.toBuildAgain.union(v.notBuilt) },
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

  // For the checks only, H4: DrasiLib's record when it begins to apply a change.
  // Its note has each component of the change that is in the graph before and
  // after it and whose creation has failed, and no other.
  def judgedNote(after: Unit): Unit = {
    val wrong = COMPS.filter(c => and {
        u.previous.get(c) != u.config.get(c), u.previous.get(c) != 0, u.config.get(c) != 0, comp(c).state == L::CreationFailed,
      } != after.notBuilt.contains(c))
    { ...after, checks: { ...after.checks, wronglyNoted: after.checks.wronglyNoted.union(wrong) } }
  }

  action beginApply = all {
    beginApplyDue,
    L::s' = L::s,
    u' = judgedNote({ ...u, phase: Applying, failedBefore: COMPS.filter(c => changedBy(c) and hasFailure(c)),
      notBuilt: COMPS.filter(c => changedBy(c) and cfg(c) != 0 and comp(c).state == L::CreationFailed),
      checks: { ...u.checks, builtAnew: NOBODY, leftFailed: NOBODY,
        failedUnbuilt: COMPS.filter(c => changedBy(c) and hasFailure(c) and mode(c) == NoUpdate),
        beganDuringABuild: COMPS.filter(c => changedBy(c) and building(c)) } }),
  }

  // H4: DrasiLib asks the graph to build a component that could not be built
  // before a change: `requestCreateAgain`, or `requestReplace` when the
  // component got an object with the settings of a change that was put back.
  action buildAgain = {
    nondet c = COMPS.oneOf()
    all {
      createDue(c) or replaceDue(c), L::mayRequest,
      L::s' = judgedAtRest(c,
        if (createDue(c)) L::spendRequest(L::after(L::s,
          L::withComponent(c, { ...comp(c), state: L::Creating, failure: L::NoFailure, retries: 0 }),
          Set(L::call(c, L::Initialize, L::CreationFailed, ""))))
        else L::judgedStops(L::s, Set(c), u.way.get(c), L::replaced(L::s, c, u.way.get(c)))),
      u' = judgedWay(if (createDue(c)) NOBODY else Set(c), u.way.get(c), { ...u, undone: u.undone.set(c, 0) }),
    }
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
    u' = { ...u, phase: NoChange, previous: NONE, limit: false, kind: NoUpdate, failedBefore: NOBODY, notBuilt: NOBODY,
      bundles: u.bundles + 1,
      checks: { ...u.checks, failedUnbuilt: NOBODY, builtAnew: NOBODY, builtLate: NOBODY,
        endedUnbuilt: u.notBuilt.filter(c => not(comp(c).object)),
        endedAbsent: COMPS.filter(c => changedBy(c) and cfg(c) != 0 and not(inGraph(c))),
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
    nondet way = WAYS.oneOf()
    all {
      ALLOWED.contains("apply"), not(L::s.shutdown), not(open), u.changes < MAX_CHANGES, target != u.config,
      not(ALLOWED.contains("membership")) implies COMPS.forall(c => (target.get(c) != 0) == (cfg(c) != 0)),
      COMPS.forall(c => (target.get(c) != 0 and cfg(c) == 0) implies not(inGraph(c))),
      ALLOWED.contains("whileAllRun") implies (u.changes > 0 or COMPS.forall(c => comp(c).state == L::Running)),
      ALLOWED.contains("oneAtATime") implies COMPS.filter(c => target.get(c) != cfg(c)).size() == 1,
      ALLOWED.contains("removeAndSwitch") implies and {
        COMPS.exists(c => target.get(c) == 0 and cfg(c) != 0),
        COMPS.exists(c => target.get(c) != 0 and cfg(c) != 0 and target.get(c) != cfg(c)),
      },
      L::s' = L::s,
      u' = { ...u,
        config: target, revision: u.revision + 1, changes: u.changes + 1,
        update: COMPS.mapBy(c =>
          if (target.get(c) == cfg(c)) mode(c)
          else if (active(c) == 0 or target.get(c) == 0 or active(c) == target.get(c) or u.undone.get(c) != 0) NoUpdate
          else kind),
        agreed: u.agreed.filter(c => target.get(c) == cfg(c)),
        stale: u.stale.filter(c => target.get(c) == cfg(c)),
        way: COMPS.mapBy(c => if (target.get(c) == cfg(c)) u.way.get(c) else way),
        phase: if (bundle) Preparing else NoChange,
        previous: if (bundle) u.config else NONE,
        limit: bundle,
        kind: if (bundle) kind else NoUpdate,
        undone: COMPS.mapBy(c => if (target.get(c) == 0) 0 else u.undone.get(c)),
        checks: { ...u.checks,
          leftFailed:
            if (bundle) COMPS.filter(c => target.get(c) != cfg(c) and comp(c).state == L::CreationFailed and not(L::canCreateAgain(c)))
            else NOBODY,
          toBuildAgain: u.checks.toBuildAgain.filter(c => target.get(c) != 0), builtAgain: NOBODY,
          addedAgain: u.checks.addedAgain.union(COMPS.filter(c => target.get(c) != 0 and cfg(c) == 0 and FIRST.get(c) != 0)),
          said: COMPS.mapBy(c => if (target.get(c) == u.config.get(c)) u.checks.said.get(c) else way) },
      },
    }
  }

  // A shutdown: `requestShutdown`. The staged objects are disposed. U1, H6: a
  // definition can have removed a component whose removal the graph was not
  // asked for yet. That one is removed with the shutdown, and its data is
  // erased. The removals of an open change are not accepted yet, so those
  // components keep their data.
  action shutdown = all {
    ALLOWED.contains("shutdown"),
    L::requestShutdownAfter(COMPS.filter(c => canRetire(c))),
    u' = { ...u,
      staged: NONE, phase: NoChange, previous: NONE, limit: false, kind: NoUpdate, failedBefore: NOBODY, notBuilt: NOBODY,
      undone: NONE, damagedKept: NOBODY,
      closedByShutdown: u.closedByShutdown or open,
      checks: { ...u.checks, failedUnbuilt: NOBODY, builtAnew: NOBODY, builtLate: NOBODY, leftFailed: NOBODY,
        toBuildAgain: NOBODY, builtAgain: NOBODY },
    },
  }

  // For the checks only: DrasiLib's record after a step of the graph or of a
  // component. It notes which components rested for their switch before it.
  def afterAStepOfTheGraph: Unit =
    u.with("checks", { ...u.checks, switchDue: COMPS.filter(c => restsForItsSwitch(c)) })

  // The steps. A `stop` returns only for a component of `free`: a model
  // that joins this one with the flow of data holds the return of a `stop`
  // back while the component drains.
  action stepWhere(free: Set[int]): bool = any {
    all { seeDue, L::s' = L::s, u' = seen },
    all { not(seeDue), noticeDue, L::s' = L::s, u' = putBack(u) },
    all { not(seeDue), not(noticeDue), switched },
    all { not(seeDue), not(noticeDue), buildAgain },
    all { not(urgent), any {
      all { lifecycleStepWhere(free), u' = afterAStepOfTheGraph },
      all { hostRequest,
        u' = { ...u, asked: u.asked + 1,
          checks: { ...u.checks, switchDue: COMPS.filter(c => restsForItsSwitch(c)), leftFailed: NOBODY } } },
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
  // The `stop` that runs ends the work at once, because the change says stop.
  def endsItsWorkAtOnce(c: int): bool = comp(c).aborts
  def stopHasFailed(c: int): bool = comp(c).state == L::Stopping and comp(c).stalled
  def isStarted(c: int): bool = L::isActive(comp(c).state)
  // The component is in the graph, and it is being removed.
  def isInGraph(c: int): bool = inGraph(c)
  def wasAddedAgain(c: int): bool = u.checks.addedAgain.contains(c)
  def isRemoved(c: int): bool = comp(c).retire == L::Removal
  // The component, or one before it, is on its way back to work.
  def isOnItsWayBack(c: int): bool =
    L::isOnItsWay(L::s.components, c) or L::waitsForOneOnItsWay(L::s.components, c)
  // For the checks only: a change has stopped a component for an update, or has
  // given it a new object, in front of one that works for a removal
  // (`noUpdateDuringARemoval` of `component_state`).
  def anUpdateCameDuringARemoval: bool = L::s.broken.contains("noUpdateDuringARemoval")
  // The last definition that changed the component says stop.
  def saysStop(c: int): bool = u.way.get(c) == L::Abort
  // The removal of the component, or of a producer of it, has stopped it at
  // once.
  def aRemovalStoppedItAtOnce(c: int): bool = endsItsWorkAtOnce(c) and
    Set(c).union(L::producersOf(c)).exists(x => isRemoved(x) and u.way.get(x) == L::Abort)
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
    u' = afterAStepOfTheGraph,
  }

  // ------------------------------------------------------------------
  // H1: DrasiLib asks only for what the lifecycle model accepts
  // ------------------------------------------------------------------

  // The shutdown alone. When a definition has removed a component and the graph
  // was not asked for that yet, the removal comes with the shutdown in one step
  // (U1, H6). In `component_state` these are two requests.
  action lifecycleShutdown = L::requestShutdownAfter(COMPS.filter(c => canRetire(c)))
  action lifecycleOrSwitch = any { L::step, lifecycleSwitch, lifecycleShutdown }

  // Each step is a step of `component_state`, or the switch, or the shutdown
  // with the removals that are still to ask for, or it changes no component.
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
    L::savedStateKeptUntilRemoval, L::resourceOutlivesObjects, L::shutdownLeavesNoObject, L::aShutdownCallsAFailedCleanupAgain,
    L::nothingToFixRunsWhatItCan, L::everyWaitIsExplained, L::causeIsOwnOrAbsentProducerOrHeldResource,
    L::aStartOfAFailedComponentThatCannotStartIsRecorded,
    L::needsFixingMatchesTheStates, L::whatLeavesNeedsOnlyItsCleanUp, L::startedHasNoCause, L::entryHoldsBackWhatWaits,
    L::fixIsAValidRequest, L::noStartOrStopAfterFailedCreation,
    L::onlyAPendingNodeWaitsForItsChange,
    L::aProducerThatLeavesBlocksItsSubscribers, L::aProducerThatLeavesFinishesFirst, L::aComponentFinishesInItsTurn,
    L::noUpdateDuringARemoval, L::aProducerThatLeavesStaysWhileItIsRead, L::aRemovalIsInProgressUntilItEnds,
    L::aRemovalThatWaitsIsACauseForItsSubscribers,
    L::noStartOrStopWhileItStops, L::aRequestForWhatIsAlreadySoChangesNothing,
    L::onlyAFailureAborts, L::aChangeStopsInItsWay, L::onlyAStopOfAChangeAborts,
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

  // H6: removals go down the graph. A definition removes a component. One that
  // takes input from it finishes its work for the change only when the first one
  // does not run any more, whether it goes too or stays and is switched. So
  // DrasiLib does not ask for its removal alone, and does not stop it for its
  // switch too early. (In which order the ones finish that the graph is asked to
  // remove is rule P5 of `component_state`. This speaks of runs with one
  // definition in which the host asks for nothing else, and of
  // drain-then-stop.)
  val removalsGoDownTheGraph = (u.changes == 1 and u.asked == 0 and not(L::s.shutdown)) implies INPUTS.forall(e => and {
      goes(e._1), comp(e._2).state == L::Stopping, comp(e._2).failure == L::NoFailure, not(comp(e._2).aborts),
    } implies not(L::isActive(comp(e._1).state)))

  // [H1] DrasiLib has the graph stop a component in the way that the last
  // definition said which changed it: for a switch, for a removal, and when a
  // change is put back. When two definitions say different ways, each counts for
  // the components that it changes, and when both change one component, the
  // later one counts. (That the graph then stops the component in that way, and
  // each component that takes input from a removed one, is rule P5 of
  // `component_state`: `aChangeStopsInItsWay`. The `stop` after a failure is an
  // abort in every case, and the retry of a `stop` that failed has the way of
  // that `stop`.)
  val aChangeStopsInTheWayThatItSaid = u.checks.stoppedOtherwise == NOBODY

  // [U1, H6] A shutdown erases the data of each component that a definition has
  // removed, also when DrasiLib had not asked the graph for that removal yet. (An
  // all-or-nothing change that is still open has removed nothing yet. A component
  // that it was to remove keeps its data: `drasilib_unit_store` shows that.)
  val aShutdownErasesWhatWasRemoved = (L::s.shutdown and not(u.closedByShutdown)) implies COMPS.forall(c =>
    (inGraph(c) and cfg(c) == 0) implies comp(c).retire == L::Removal)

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

  // [H4] While a change is prepared, a component without an object does not fail
  // it: its creation had failed before, and it stays failed. Only an object that
  // cannot be stopped fails the change then.
  val anEarlierFailureDoesNotFailAPreparedChange =
    u.phase == Preparing implies COMPS.forall(c => failsTheChange(c) implies comp(c).object)

  // [H4] When DrasiLib had begun to apply the change, a put-back builds each
  // component again that could not be built before the change. So at rest it
  // has no object with the settings of a change that was put back, unless the
  // clean-up of that object failed and waits for a retry.
  val aPutBackBuildsAFailedCreationAgain = atRest implies u.checks.toBuildAgain.forall(c => comp(c).stalled)

  // [H4] Nothing is done to a component that could not be built before DrasiLib
  // begins to apply the change, and a put-back before that leaves it as it was:
  // its creation is failed, and a retry is the way out. (This is about a failure
  // after which the graph does not try again by itself, as long as the host asks
  // for nothing.)
  val aPutBackBeforeTheApplyLeavesAFailedCreation =
    u.checks.leftFailed.forall(c => comp(c).state == L::CreationFailed)

  // [H4] DrasiLib applies a change whole only when each component has its
  // settings that could not be built before it.
  val anAppliedChangeHasBuiltAFailedCreation = u.checks.endedUnbuilt == NOBODY

  // [H4] When DrasiLib begins to apply a change, it notes which components could
  // not be built before the change, and it notes all of them and no other. A
  // put-back uses that note.
  val theChangeKnowsWhatCouldNotBeBuilt = u.checks.wronglyNoted == NOBODY

  // [H4] An all-or-nothing change takes its turn after the definition before it.
  // DrasiLib ends it as applied only when each component to which it gives
  // settings is in the graph: one that is not there yet could still fail with
  // these settings, and then nothing would be put back.
  val noChangeIsAppliedBeforeItsComponentsAreThere = u.checks.endedAbsent == NOBODY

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
    all { not(noticeDue), not(seeDue), buildAgain },
    all {
      not(urgent),
      any {
        all {
          any {
            L::create, L::createAgain, graphStarts, L::beginDispose, L::eraseCompletes,
            L::creationReturns, L::creationCleanupReturns, L::startReturns, L::ranWithoutFailure,
            stopReturnsAmong(free), L::disposeReturns,
          },
          u' = afterAStepOfTheGraph,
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
    noNodeWaitsForAChangeThatEnded, removalsAreLast, removalsGoDownTheGraph, noStagedObjectIsLeft, shutdownLeavesNothingStaged,
    theOldObjectIsNotStartedAgain, theOldObjectIsKeptWhileTheChangeIsOpen, theOldObjectIsNotDisposedEarly,
    nothingIsAppliedWhileTheChangeIsPrepared, noObjectHasTheSettingsOfAChangeThatIsPrepared,
    noChangeIsAppliedDuringABuild,
    anEarlierFailureDoesNotFailTheChange, aWithdrawalPutsTheChangeBack, aChangeStopsInTheWayThatItSaid,
    aPutBackBuildsAFailedCreationAgain, aPutBackBeforeTheApplyLeavesAFailedCreation, anAppliedChangeHasBuiltAFailedCreation,
    theChangeKnowsWhatCouldNotBeBuilt, noChangeIsAppliedBeforeItsComponentsAreThere,
    noChangeIsAppliedBesideANewFailure, aDamagedObjectThatComesBackIsNeverStarted, onlyAStagedObjectIsKeptDamaged,
    aShutdownErasesWhatWasRemoved,
  }

  // ------------------------------------------------------------------
  // Witnesses: expected to be violated
  // ------------------------------------------------------------------

  def allRun: bool = COMPS.forall(c => cfg(c) == 0 or (comp(c).state == L::Running and active(c) == cfg(c)))

  // A later definition is applied and the graph is as it says.
  val witnessNoGraphAsAccepted = not(atRest and u.revision > 1 and u.putBacks == 0 and allRun)
  // A running component is switched to a new object, which runs.
  val witnessNoSwitch = not(atRest and u.swaps != Set() and not(u.switchedFailed) and allRun)
  // H1: a change that says stop stops a component at once: for its switch, for
  // the switch back when the change is put back, and for its removal.
  val witnessNoSwitchAtOnce = not(open and COMPS.exists(c => L::isToldToAbort(c) and needsNew(c)))
  val witnessNoSwitchBackAtOnce = not(COMPS.exists(c => L::isToldToAbort(c) and u.backs.contains(c) and needsNew(c)))
  val witnessNoRemovalAtOnce = not(COMPS.exists(c => L::isToldToAbort(c) and comp(c).retire == L::Removal))
  // H1: it goes at once, with the object that it got from the change, and is
  // built again with its settings from before (H4).
  val witnessNoBuildAgainAtOnce = not(COMPS.exists(c => L::isToldToAbort(c) and comp(c).retire == L::Replacement))
  // H6: with stop a component and a producer of it that goes too stop in one
  // step.
  val witnessNoRemovalOfBothAtOnce = not(INPUTS.exists(e => and {
    L::isToldToAbort(e._1), L::isToldToAbort(e._2), comp(e._1).retire == L::Removal, comp(e._2).retire == L::Removal }))
  // H4: a component could not be built before the change. The change built it,
  // and DrasiLib is about to end the change as applied: the component runs.
  val witnessNoFailedCreationBuiltByAChange =
    not(not(urgent) and endChangeDue and u.notBuilt.exists(c => comp(c).state == L::Running and active(c) == cfg(c)))
  // H4: it could not be built with the settings of the change either, and the
  // change was put back.
  val witnessNoBuildAgainAfterASecondFailure =
    not(COMPS.exists(c => u.undone.get(c) != 0 and comp(c).state == L::CreationFailed))
  // H4: it runs with the settings of the change when the change is put back.
  val witnessNoBuildAgainAfterItsNewObjectRan =
    not(COMPS.exists(c => u.undone.get(c) != 0 and comp(c).state == L::Running))
  // H4: the graph was building it with the settings of the change.
  val witnessNoPutBackDuringThatBuild =
    not(COMPS.exists(c => u.undone.get(c) != 0 and comp(c).state == L::Creating))
  // H4: after the put-back it is built again, and runs with its settings from
  // before the change.
  val witnessNoRunAfterTheBuildAgain =
    not(atRest and u.checks.builtAgain.exists(c => comp(c).state == L::Running and active(c) == cfg(c)))
  // H4: it cannot be built again, as before the change.
  val witnessNoFailedCreationAfterTheBuildAgain =
    not(atRest and u.checks.builtAgain.exists(c => comp(c).state == L::CreationFailed))
  // H4: the next all-or-nothing change is open, and the build that the put-back
  // asks for has still to begin.
  val witnessNoChangeIsOpenBeforeTheBuildAgain = not(open and COMPS.exists(c => changedBy(c) and u.undone.get(c) != 0))
  // H4, H6: an all-or-nothing change is open, and the node that it adds waits
  // for a component that still works for a removal. Its time limit runs.
  val witnessNoNodeWaitsInAnOpenChange = not(open and u.limit and COMPS.exists(c =>
    addedByChange(c) and isToBeAdded(c) and not(canAdmit(c))))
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
  // A definition removes a component and a producer of it. The producer still
  // finishes its work, and the component runs on.
  val witnessNoRemovalWaitsForAProducer = not(INPUTS.exists(e => and {
    goes(e._1), goes(e._2), comp(e._1).state == L::Stopping, comp(e._2).retire == L::Removal, comp(e._2).state == L::Running }))
  // A definition removes two producers of a component that stays. One of them
  // has finished, the other one has not, and the component runs on for it.
  val witnessNoReaderRunsOnForTheLastProducer = not(COMPS.exists(c => L::runsOnForTheLastProducer(c)
    and comp(c).retire == L::NoRetirement and u.changes == 1))
  // A definition removes a producer and gives a component that reads it a new
  // object. That object is ready, and the component runs on with the old one
  // until the producer has finished.
  val witnessNoSwitchWaitsForAProducer = not(INPUTS.exists(e => and {
    goes(e._1), comp(e._1).state == L::Stopping, switchReady(e._2), comp(e._2).state == L::Running }))
  // The same the other way round: the new object of a producer is ready, and the
  // producer runs on with the old one until the component that reads it, and
  // that goes, has finished.
  val witnessNoSwitchWaitsForAReader = not(INPUTS.exists(e => and {
    goes(e._2), comp(e._2).state == L::Stopping, switchReady(e._1), comp(e._1).state == L::Running }))
  // H6: the producer had stopped for its switch when a later definition removed
  // the component that reads it. The exchange goes on, and that one runs on until
  // the new object works.
  val witnessNoExchangeGoesOnDuringARemoval = not(INPUTS.exists(e => and {
    comp(e._2).retire == L::Removal, comp(e._2).state == L::Running, u.swaps.contains(e._1), active(e._1) == cfg(e._1),
    comp(e._1).state == L::Starting }))
  // H1: a later definition that says stop gives a component a new object, while
  // a producer of it finishes for a definition that said drain-then-stop. The
  // component is not stopped for that.
  val witnessNoSwitchWithStopWaitsForADrain = not(INPUTS.exists(e => and {
    goes(e._1), comp(e._1).state == L::Stopping, not(comp(e._1).aborts), u.way.get(e._1) == L::Drain,
    switchReady(e._2), comp(e._2).state == L::Running, u.way.get(e._2) == L::Abort }))
  // H6: the clean-up of a component that is removed has failed for good, so its
  // removal waits for a retry. After that a producer of it is stopped for its
  // switch.
  val witnessNoSwitchBesideARemovalThatWaits = not(INPUTS.exists(e => and {
    comp(e._2).retire == L::Removal, comp(e._2).stalled, switchReady(e._1), comp(e._1).state == L::Stopping,
    comp(e._1).failure == L::NoFailure,
    L::s.calls.exists(k => k.component == e._1 and k.hook == L::StopHook and k.from != L::Stopping) }))
  // The same for a switch of an all-or-nothing change, which is applied whole.
  val witnessNoChangeAppliedBesideARemovalThatWaits = not(atRest and u.bundles > 0 and u.putBacks == 0 and INPUTS.exists(e => and {
    comp(e._2).retire == L::Removal, comp(e._2).stalled, u.swaps.contains(e._1), comp(e._1).state == L::Running }))
  // H1: a component that the change had added is removed at once when the change
  // is put back, because the change says stop.
  val witnessNoAddedComponentStopsAtOnce = not(u.putBacks > 0 and COMPS.exists(c =>
    FIRST.get(c) == 0 and L::isToldToAbort(c) and comp(c).retire == L::Removal))
  val witnessNoSwitchBehindARemoval = not(atRest and INPUTS.exists(e => and {
    FIRST.get(e._1) != 0, not(inGraph(e._1)), u.swaps.contains(e._2), comp(e._2).state == L::Blocked }))
  // A definition removes a component, and the node leaves the graph.
  val witnessNoRemoval = not(atRest and COMPS.exists(c => FIRST.get(c) != 0 and cfg(c) == 0 and not(inGraph(c))))
  // A definition adds a component, which runs.
  val witnessNoAddition = not(atRest and COMPS.exists(c => FIRST.get(c) == 0 and cfg(c) != 0) and allRun)
  // A shutdown ends an open change.
  val witnessNoShutdownOfAnOpenChange = not(u.closedByShutdown)
  // U1: a definition has removed a component, and the shutdown comes before
  // DrasiLib has asked the graph for the removal. It is removed all the same.
  val witnessNoRemovalWithAShutdown = not(L::s.shutdown and L::s.requests == 1 and COMPS.exists(c => comp(c).retire == L::Removal))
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
  // H4: an all-or-nothing change is applied whole, and a component that it
  // changes was failed before and is failed still: it could not be built, and the
  // clean-up of that has failed for good. (One whose clean-up has not failed is
  // built by the change.)
  val witnessNoChangeAppliedBesideAnEarlierFailure =
    not(atRest and u.bundles > 0 and COMPS.exists(c => cfg(c) != FIRST.get(c) and hasFailure(c) and active(c) != cfg(c)))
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
    N = 2, INPUTS = Set(), AUTO_START = Set(0, 1), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 4, MAX_FAULTS = 1,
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
// check: unit_change_all_or_nothing invariant aPutBackBuildsAFailedCreationAgain holds
// check: unit_change_all_or_nothing invariant aPutBackBeforeTheApplyLeavesAFailedCreation holds
// check: unit_change_all_or_nothing invariant anAppliedChangeHasBuiltAFailedCreation holds
// check: unit_change_all_or_nothing invariant witnessNoFailedCreationBuiltByAChange violated -- witness: a component could not be built before the change, and the change builds it
// check: unit_change_all_or_nothing invariant witnessNoBuildAgainAfterItsNewObjectRan violated -- witness: it runs with the settings of the change when the change is put back
// check: unit_change_all_or_nothing invariant witnessNoPutBackDuringThatBuild violated -- witness: the change is put back while the graph builds it with the settings of the change
// check: unit_change_all_or_nothing invariant witnessNoRunAfterTheBuildAgain violated -- witness: after the put-back it is built again, and runs with its settings from before
// check: unit_change_all_or_nothing temporal onlyLifecycleSteps holds
// check: unit_change_all_or_nothing invariant witnessNoGraphAsAccepted violated -- witness
// check: unit_change_all_or_nothing invariant witnessNoOpenChange violated -- witness
// check: unit_change_all_or_nothing invariant witnessNoChangeAppliedWhole violated -- witness
// check: unit_change_all_or_nothing invariant witnessNoPutBack violated -- witness
// check: unit_change_all_or_nothing invariant witnessNoSwitchBack violated -- witness
// check: unit_change_all_or_nothing invariant witnessNoFailedAfterSwitchBack violated -- witness
// check: unit_change_all_or_nothing invariant witnessNoPutBackAtTheLimit violated -- witness
// check: unit_change_all_or_nothing invariant witnessNoOldObjectKept violated -- witness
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
    N = 2, INPUTS = Set(), AUTO_START = Set(0, 1), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 4, MAX_FAULTS = 1,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("InPlace", "Recreate"),
    ALLOWED = Set("apply", "allOrNothing", "limit"), MAX_CHANGES = 1, MAX_REFUSALS = 1, HOST_REQUESTS = 0
  ).*
}

// `email` could not be built before the change. The change builds it with its
// new settings, and is applied or put back. That build can fail too, and so can
// the build after the put-back. When the clean-up of the first failed creation
// failed, `email` waits for a retry, and the change does not wait for it. A
// second change can come before the build after the put-back has begun.
// check: unit_change_failed_creation invariant theRulesOfAChangeHold holds
// check: unit_change_failed_creation invariant anOpenChangeNeverRests holds
// check: unit_change_failed_creation invariant theBoundHoldsNothingBack holds
// check: unit_change_failed_creation invariant anEarlierFailureDoesNotFailAPreparedChange holds
// check: unit_change_failed_creation invariant witnessNoChangeAppliedBesideAnEarlierFailure violated -- witness: `email` could not be built, its clean-up has failed for good, and the change is applied whole beside it
// check: unit_change_failed_creation invariant witnessNoBuildAgainAfterASecondFailure violated -- witness: `email` could not be built with the settings of the change either, and the change is put back
// check: unit_change_failed_creation invariant witnessNoFailedCreationAfterTheBuildAgain violated -- witness: after the put-back `email` cannot be built with its settings from before, as before the change
// check: unit_change_failed_creation invariant witnessNoChangeIsOpenBeforeTheBuildAgain violated -- witness: the first change is put back while `email` is being built with its settings, and the second one is accepted at once
// check: unit_change_failed_creation temporal onlyLifecycleSteps holds
// check: unit_change_failed_creation temporal everyChangeEndsWithoutItsLimit holds
// check: unit_change_failed_creation temporal theGraphSettles holds
module unit_change_failed_creation {
  import unit_change(
    N = 1, INPUTS = Set(), AUTO_START = Set(0), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 6, MAX_FAULTS = 3,
    VERSIONS = 2, FIRST = Map(0 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing", "limit"), MAX_CHANGES = 2, MAX_REFUSALS = 0, HOST_REQUESTS = 0
  ).*
}

// The two ways of a change (H1). `email` gets a new object by an all-or-nothing
// change, with drain-then-stop or with stop. The change is applied or put back.
// check: unit_change_ways invariant theRulesOfAChangeHold holds
// check: unit_change_ways invariant aChangeStopsInTheWayThatItSaid holds
// check: unit_change_ways invariant anOpenChangeNeverRests holds
// check: unit_change_ways invariant theBoundHoldsNothingBack holds
// check: unit_change_ways temporal onlyLifecycleSteps holds
// check: unit_change_ways temporal everyChangeEndsWithoutItsLimit holds
// check: unit_change_ways temporal theGraphSettles holds
// check: unit_change_ways invariant witnessNoSwitchAtOnce violated -- witness: `email` is stopped at once for its switch
// check: unit_change_ways invariant witnessNoSwitchBackAtOnce violated -- witness: the change is put back, and `email` is stopped at once for the switch back
// check: unit_change_ways invariant witnessNoBuildAgainAtOnce violated -- witness: `email` could not be built before the change, and it stops at once for the build after the put-back
module unit_change_ways {
  import unit_change(
    N = 1, INPUTS = Set(), AUTO_START = Set(0), RETRY_LIMIT = 0, WAYS = Set("Drain", "Abort"), MAX_REQUESTS = 2, MAX_FAULTS = 1,
    VERSIONS = 2, FIRST = Map(0 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing", "limit"), MAX_CHANGES = 1, MAX_REFUSALS = 0, HOST_REQUESTS = 0
  ).*
}

// An all-or-nothing change adds `email`, with drain-then-stop or with stop. When
// it is put back, `email` can be running, and it is removed in the way of the
// change.
// check: unit_change_ways_added invariant theRulesOfAChangeHold holds
// check: unit_change_ways_added invariant aChangeStopsInTheWayThatItSaid holds
// check: unit_change_ways_added invariant theBoundHoldsNothingBack holds
// check: unit_change_ways_added temporal onlyLifecycleSteps holds
// check: unit_change_ways_added temporal everyChangeEndsWithoutItsLimit holds
// check: unit_change_ways_added temporal theGraphSettles holds
// check: unit_change_ways_added invariant witnessNoAddedComponentStopsAtOnce violated -- witness: `email` runs with the object of the change, the change is put back, and `email` stops at once
module unit_change_ways_added {
  import unit_change(
    N = 1, INPUTS = Set(), AUTO_START = Set(0), RETRY_LIMIT = 0, WAYS = Set("Drain", "Abort"), MAX_REQUESTS = 1, MAX_FAULTS = 1,
    VERSIONS = 1, FIRST = Map(0 -> 0), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing", "membership", "limit"), MAX_CHANGES = 1, MAX_REFUSALS = 1, HOST_REQUESTS = 0
  ).*
}

// The same for removals. `orders` (0) sends to `big-orders` (1), and a
// definition removes one of them or both.
// check: unit_change_ways_removal invariant theRulesOfAChangeHold holds
// check: unit_change_ways_removal invariant aChangeStopsInTheWayThatItSaid holds
// check: unit_change_ways_removal invariant theBoundHoldsNothingBack holds
// check: unit_change_ways_removal temporal onlyLifecycleSteps holds
// check: unit_change_ways_removal temporal theGraphSettles holds
// check: unit_change_ways_removal invariant witnessNoRemovalAtOnce violated -- witness: a component is removed with stop
// check: unit_change_ways_removal invariant witnessNoRemovalOfBothAtOnce violated -- witness: with stop `orders` and `big-orders`, which go together, stop in one step
// check: unit_change_ways_removal invariant witnessNoRemovalWaitsForAProducer violated -- witness: with drain-then-stop `orders` finishes first, and `big-orders` runs on
module unit_change_ways_removal {
  import unit_change(
    N = 2, INPUTS = Set((0, 1)), AUTO_START = Set(0, 1), RETRY_LIMIT = 0, WAYS = Set("Drain", "Abort"), MAX_REQUESTS = 2, MAX_FAULTS = 1,
    VERSIONS = 1, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "membership"), MAX_CHANGES = 1, MAX_REFUSALS = 0, HOST_REQUESTS = 0
  ).*
}

// One definition removes several components (H6). `left` (0) and `right` (1)
// send to `joined` (2), and the definition removes any of the three.
// check: unit_change_two_producers invariant theRulesOfAChangeHold holds
// check: unit_change_two_producers invariant theBoundHoldsNothingBack holds
// check: unit_change_two_producers temporal onlyLifecycleSteps holds
// check: unit_change_two_producers temporal theGraphSettles holds
// check: unit_change_two_producers invariant witnessNoReaderRunsOnForTheLastProducer violated -- witness: a definition removes `left` and `right`, `left` has finished, and `joined` runs on for `right`
module unit_change_two_producers {
  import unit_change(
    N = 3, INPUTS = Set((0, 2), (1, 2)), AUTO_START = Set(0, 1, 2), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    VERSIONS = 1, FIRST = Map(0 -> 1, 1 -> 1, 2 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "membership"), MAX_CHANGES = 1, MAX_REFUSALS = 0, HOST_REQUESTS = 0
  ).*
}

// The same with a short cut: `orders` (0) -> `big-orders` (1) -> `joined` (2),
// and `orders` -> `joined`.
// check: unit_change_short_cut invariant theRulesOfAChangeHold holds
// check: unit_change_short_cut invariant theBoundHoldsNothingBack holds
// check: unit_change_short_cut temporal theGraphSettles holds
// check: unit_change_short_cut invariant witnessNoReaderRunsOnForTheLastProducer violated -- witness: a definition removes `orders` and `big-orders`, `orders` has finished, and `joined` runs on for `big-orders`
// check: unit_change_short_cut invariant witnessNoRemovalWaitsForAProducer violated -- witness: `orders` finishes first, and `big-orders`, which goes too, runs on
module unit_change_short_cut {
  import unit_change(
    N = 3, INPUTS = Set((0, 1), (1, 2), (0, 2)), AUTO_START = Set(0, 1, 2), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    VERSIONS = 1, FIRST = Map(0 -> 1, 1 -> 1, 2 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "membership"), MAX_CHANGES = 1, MAX_REFUSALS = 0, HOST_REQUESTS = 0
  ).*
}

// A removal beside a switch (H6): `orders` (0) -> `big-orders` (1). A definition
// removes one of the two and gives the other one settings that need a new
// object, or a second definition does that, and the two can say different ways
// of stopping. As long as a component that is removed with drain-then-stop
// finishes its work, the other one keeps its object. One thing can fail, and the
// graph tries it again.
// check: unit_change_removal_and_switch invariant theRulesOfAChangeHold holds
// check: unit_change_removal_and_switch invariant theBoundHoldsNothingBack holds
// check: unit_change_removal_and_switch temporal onlyLifecycleSteps holds
// check: unit_change_removal_and_switch temporal theGraphSettles holds
// check: unit_change_removal_and_switch invariant witnessNoSwitchWaitsForAProducer violated -- witness: the new object of `big-orders` is ready, and it runs on with the old one because `orders` has not finished
// check: unit_change_removal_and_switch invariant witnessNoSwitchBehindARemoval violated -- witness: then `orders` has left, and `big-orders` is Blocked with the new object
// check: unit_change_removal_and_switch invariant witnessNoSwitchWaitsForAReader violated -- witness: the new object of `orders` is ready, and it runs on with the old one because `big-orders`, which goes, has not finished
// check: unit_change_removal_and_switch invariant witnessNoExchangeGoesOnDuringARemoval violated -- witness: `orders` has stopped for its switch, a second definition removes `big-orders`, and it runs on until `orders` has its new object and works
// check: unit_change_removal_and_switch invariant witnessNoSwitchWithStopWaitsForADrain violated -- witness: `orders` is removed with drain-then-stop, and a second definition that says stop does not end the run of `big-orders` before `orders` has finished
module unit_change_removal_and_switch {
  import unit_change(
    N = 2, INPUTS = Set((0, 1)), AUTO_START = Set(0, 1), RETRY_LIMIT = 1, WAYS = Set("Drain", "Abort"), MAX_REQUESTS = 6, MAX_FAULTS = 1,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "membership", "whileAllRun"), MAX_CHANGES = 2, MAX_REFUSALS = 0, HOST_REQUESTS = 0
  ).*
}

// A removal that waits for a retry holds no other change back. The pair again,
// with two definitions, best effort or all-or-nothing, where one thing can fail.
// The `stop` or the `dispose` of a component that is removed can fail for good,
// and the change that gives the other one a new object ends all the same.
// check: unit_change_removal_that_waits invariant theRulesOfAChangeHold holds
// check: unit_change_removal_that_waits invariant anOpenChangeNeverRests holds
// check: unit_change_removal_that_waits invariant theBoundHoldsNothingBack holds
// check: unit_change_removal_that_waits temporal everyChangeEndsWithoutItsLimit holds
// check: unit_change_removal_that_waits temporal theGraphSettles holds
// check: unit_change_removal_that_waits invariant witnessNoSwitchBesideARemovalThatWaits violated -- witness: the clean-up of `big-orders`, which is removed, has failed for good, and after that `orders` is stopped for its new object
// check: unit_change_removal_that_waits invariant witnessNoChangeAppliedBesideARemovalThatWaits violated -- witness: the removal of `big-orders` waits for a retry, and an all-or-nothing change of `orders` is applied whole
module unit_change_removal_that_waits {
  import unit_change(
    N = 2, INPUTS = Set((0, 1)), AUTO_START = Set(0, 1), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 8, MAX_FAULTS = 1,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing", "membership", "whileAllRun"), MAX_CHANGES = 2, MAX_REFUSALS = 0, HOST_REQUESTS = 0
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
    N = 2, INPUTS = Set((0, 1)), AUTO_START = Set(0, 1), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 4, MAX_FAULTS = 2,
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
// check: unit_change_membership invariant aShutdownErasesWhatWasRemoved holds
// check: unit_change_membership invariant witnessNoRemovalWithAShutdown violated -- witness: a definition removes `orders`, the shutdown comes before the graph was asked for that, and `orders` is told to erase its data
// check: unit_change_membership invariant theBoundHoldsNothingBack holds
// check: unit_change_membership temporal onlyLifecycleSteps holds
// check: unit_change_membership invariant removalsGoDownTheGraph holds
// check: unit_change_membership invariant witnessNoRemoval violated -- witness
// check: unit_change_membership invariant witnessNoRemovalWaitsForAProducer violated -- witness: a definition removes `orders` and `big-orders`: `orders` finishes first, and `big-orders` runs on
// check: unit_change_membership invariant witnessNoAddition violated -- witness
// check: unit_change_membership temporal everyChangeEnds holds
// check: unit_change_membership temporal theGraphSettles holds
module unit_change_membership {
  import unit_change(
    N = 2, INPUTS = Set((0, 1)), AUTO_START = Set(0, 1), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 4, MAX_FAULTS = 1,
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
    N = 2, INPUTS = Set(), AUTO_START = Set(0, 1), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 7, MAX_FAULTS = 1,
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
    N = 2, INPUTS = Set((0, 1)), AUTO_START = Set(0, 1), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 4, MAX_FAULTS = 1,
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
    N = 2, INPUTS = Set((0, 1)), AUTO_START = Set(0, 1), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 4, MAX_FAULTS = 1,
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
    N = 2, INPUTS = Set((0, 1)), AUTO_START = Set(0, 1), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 4, MAX_FAULTS = 1,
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
// check: unit_change_damaged_blocked invariant witnessNoNodeWaitsInAnOpenChange violated -- witness: `orders` was removed and has left, `big-orders` still finishes, and an all-or-nothing change adds `orders` again
// check: unit_change_damaged_blocked invariant witnessNoFailedFromBlocked violated -- witness: the component whose damaged object comes back goes from Blocked to Failed
module unit_change_damaged_blocked {
  import unit_change(
    N = 2, INPUTS = Set((0, 1)), AUTO_START = Set(0, 1), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 8, MAX_FAULTS = 1,
    VERSIONS = 2, FIRST = Map(0 -> 1, 1 -> 1), KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing", "membership", "limit"), MAX_CHANGES = 2, MAX_REFUSALS = 0, HOST_REQUESTS = 0
  ).*
}
