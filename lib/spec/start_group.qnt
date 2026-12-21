// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// Start groups: how the graph controller decides the members of a start
// group, connected by `RequiresRunning` producer-subscriber relationships
// and readiness requirements, and starts the members it held back once what
// they wait for runs.
//
// What it describes (DrasiLib files and symbols):
// - lib/src/graph/engine/controller/start.rs: `begin_start`,
//   `advance_start`, `advance_start_group`, `decide_start_members` (one pass
//   over the undecided members, subscribers first, in reverse
//   `graph.order`) and `finish_start_group`; `StartOutcome` (`Started`,
//   `StartFailed`, `AlreadyRunning`, `NotCreated`, `NotRequested`,
//   `Blocked`).
// - lib/src/graph/engine/controller/additions.rs: `pending_auto_start` and
//   its `eligible` start of held-back members in `advance_additions`, the
//   readiness promotion of a member that confirms readiness, and
//   `readiness_satisfied` (`require_downstream_ready`).
// - lib/src/graph/engine/controller/event_loop.rs: the controller loop that
//   advances the start groups after each event, again while a group
//   finishes, and otherwise waits for the next event.
// - lib/src/graph/engine/controller/completion.rs: a Start's completion
//   (`Running`, or `Starting` until readiness is confirmed, and
//   `ComponentControl::ready`) and `fail_operation` (`Failed`).
// - lib/src/graph/control.rs: `PeerPlane::downstream_ready`.
// - lib/src/graph/component/lifecycle.rs: `ActivationCoupling`
//   (`RequiresRunning`, `Independent`), `RelationshipPolicy::activation`,
//   `LifecyclePolicy::auto_start`, `ComponentLifecycle`.
// - lib/src/definition/compatibility.rs (`Matcher::activation`,
//   `check_configuration`, `check_creation`),
//   lib/src/management/creation.rs (`check_start`) and
//   components/contracts/src/component/compatibility.rs (`Wait`,
//   `WaitEdge`, `wait_cycle`): rule R1, which refuses a definition whose
//   activation wait graph has a cycle.
// - Maintainers guide: "Declaration, construction and readiness are
//   different facts" and "Control messages" (`require_downstream_ready`;
//   "opposing requirements deadlock").
//
// Members are abstract components of any role. The environment chooses
// each member's configuration and the outcome of its Start: a member may be
// created or not (its creation failed, or waits for a dependency that may
// arrive later), have auto-start disabled (and be started explicitly later),
// wait for an unbound connection (that may be bound later), fail to launch
// its Start, need readiness confirmation (and confirm it, or never), and its
// start hook may succeed or fail (a hang ends as a failure at its deadline).
//
// Abstracted away: data, pipes and processing; stops, drains, retirement,
// replacement and quarantine; control-only links and subscriptions; the
// start reports and their callers; `waiting_for` texts; deferred
// activation, startup cancellation and the reconciliation's own holds
// (`connecting`, CW-169). A member's start ends Running, Starting (awaiting
// confirmation) or Failed, and does not change afterwards. A readiness
// requirement is given only to members with subscribers.
//
// Bounds: N members in topological order 0..N-1 connected by EDGES, fixed by
// the instances at the end of the file; every configuration of the members
// and relationships is explored.

module start_group {
  // ------------------------------------------------------------------
  // Constants
  // ------------------------------------------------------------------

  // Behaviour switch: `advance_start_group` makes one pass over the members
  // per call, as before 93ba98c33, instead of repeating passes until one
  // decides no member without launching its Start.
  const SINGLE_PASS: bool
  // Rule R1 refuses a configuration whose activation wait graph has a
  // cycle. DrasiLib's definition check applies it: check point 1
  // (`check_configuration`, for definitions, directed changes and entry
  // edits) refuses the definition, and check point 2 at a start
  // (`check_start`) leaves the cycle's culprit uncreated; the model applies
  // it as a refusal. The graph's own API (`GraphBuilder`,
  // `ComponentAddition` and `ComponentHandle::require_downstream_ready`,
  // reconciliation of a `DesiredTopology`) does not apply it, nor does check
  // point 1 for a process-local `ComponentBatch`.
  const REFUSE_WAIT_CYCLES: bool
  // Members 0..N-1, in `graph.order` (producers before subscribers), and the
  // data relationships (producer, subscriber) between them.
  const N: int
  const EDGES: Set[(int, int)]

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  // What a member is, as the start decision sees it.
  type Class =
    | ReadyOnStart             // created, requested, bound; ready when its start hook succeeds
    | ConfirmsReadiness        // `requires_readiness_confirmation`: ready when it confirms
    | AutoStartOff             // `LifecyclePolicy::auto_start` is false: NotRequested
    | CreationWaits            // not created: waits for a creation dependency
    | CreationFails            // not created: its creation failed
    | Unbound                  // a required connection is not bound: Blocked
    | LaunchFails              // launching its Start fails: StartFailed

  type ComponentLifecycle = Stopped | Starting | Running | Failed

  type Member = {
    class: Class,
    created: bool,
    requested: bool,
    bound: bool,
    lifecycle: ComponentLifecycle,
    startActive: bool,
    processActive: bool,
    planeReady: bool,
    failed: bool,
  }

  // A start group (`Starting`): its selected members, the undecided ones,
  // and the members it starts with force.
  type Group = { selected: Set[int], pending: Set[int], force: Set[int] }

  type State = {
    // The configuration (fixed after the initial state).
    requiresRunning: Set[(int, int)],
    readinessRequired: Set[int],
    // Members and controller.
    members: int -> Member,
    groups: List[Group],
    autoStart: Set[int],
    autoForce: Set[int],
    wake: bool,
    // Monitors of the last step: members whose Start was launched while a
    // `RequiresRunning` producer did not run, or while a subscriber of a
    // readiness-gated producer was not ready; whether a held-back member's
    // start group began.
    launchedBehindProducer: Set[int],
    launchedBeforeSubscribersReady: Set[int],
    autoStartBegun: bool,
  }

  var s: State

  // ------------------------------------------------------------------
  // Configuration
  // ------------------------------------------------------------------

  pure val MEMBERS: Set[int] = 0.to(N - 1)
  pure val PRODUCERS: Set[int] = EDGES.map(e => e._1)
  pure val CLASSES: Set[Class] =
    Set(ReadyOnStart, ConfirmsReadiness, AutoStartOff, CreationWaits, CreationFails, Unbound, LaunchFails)

  pure def subscribersOf(m: int): Set[int] = EDGES.filter(e => e._1 == m).map(e => e._2)

  // The activation wait graph of rule R1 (`Wait`): a subscriber with
  // `requiresRunning` waits for its producer; a producer with
  // `waitForSubscribers` (`require_downstream_ready`) waits for each
  // subscriber.
  pure def waitEdges(rr: Set[(int, int)], ready: Set[int]): Set[(int, int)] =
    rr.map(e => (e._2, e._1)).union(EDGES.filter(e => ready.contains(e._1)))

  // `wait_cycle`: some member waits, transitively, for itself.
  pure def hasWaitCycle(rr: Set[(int, int)], ready: Set[int]): bool = {
    val w = waitEdges(rr, ready)
    val closure = range(0, N).foldl(w, (c, _) =>
      c.union(tuples(c, c).filter(p => p._1._2 == p._2._1).map(p => (p._1._1, p._2._2))))
    MEMBERS.exists(m => closure.contains((m, m)))
  }

  pure def initialMember(c: Class): Member = {
    class: c,
    created: not(c == CreationWaits or c == CreationFails),
    requested: c != AutoStartOff,
    bound: c != Unbound,
    lifecycle: Stopped,
    startActive: false,
    processActive: false,
    planeReady: false,
    failed: c == CreationFails,
  }

  // ------------------------------------------------------------------
  // Helpers
  // ------------------------------------------------------------------

  pure def member(st: State, m: int): Member = st.members.get(m)

  pure def updMember(st: State, m: int, f: Member => Member): State =
    st.with("members", st.members.set(m, f(member(st, m))))

  // The `RequiresRunning` producers of `m` that do not run.
  pure def stoppedProducers(st: State, m: int): Set[int] =
    st.requiresRunning.filter(e => e._2 == m and member(st, e._1).lifecycle != Running).map(e => e._1)

  // `readiness_satisfied`: a member that requires downstream readiness has
  // subscribers and each of them published readiness (`downstream_ready`).
  pure def readinessSatisfied(st: State, m: int): bool =
    not(st.readinessRequired.contains(m))
      or (subscribersOf(m) != Set() and subscribersOf(m).forall(d => member(st, d).planeReady))

  // The member's Start is in flight, or its Process runs while it is still
  // Starting (awaiting its readiness confirmation).
  pure def starting(st: State, m: int): bool =
    member(st, m).startActive or (member(st, m).processActive and member(st, m).lifecycle == Starting)

  // `Operations::conflicts` for a start: a start group still holds the
  // member undecided, or its Start runs for a group that selects it.
  pure def conflicts(st: State, m: int): bool =
    st.groups.foldl(false, (c, g) => c or g.pending.contains(m) or (g.selected.contains(m) and member(st, m).startActive))

  // `begin_start`: a new group of `selected`, started with `force`.
  pure def beginStart(st: State, selected: Set[int], force: Set[int]): State =
    st.with("groups", st.groups.append({ selected: selected, pending: selected, force: force }))

  // `launch_guarded` for a Start. Launching fails for some members
  // (`fail_operation`: Failed, StartFailed); otherwise the member is
  // Starting and its readiness is reset (`reset_ready`).
  pure def launchStart(st: State, m: int): State = {
    val s1 = st
      .with("launchedBehindProducer",
        if (stoppedProducers(st, m) != Set()) st.launchedBehindProducer.union(Set(m)) else st.launchedBehindProducer)
      .with("launchedBeforeSubscribersReady",
        if (not(readinessSatisfied(st, m))) st.launchedBeforeSubscribersReady.union(Set(m))
        else st.launchedBeforeSubscribersReady)
    if (member(st, m).class == LaunchFails)
      updMember(s1, m, x => x.with("lifecycle", Failed).with("failed", true)).with("autoStart", s1.autoStart.exclude(Set(m)))
    else updMember(s1, m, x => x.with("startActive", true).with("lifecycle", Starting).with("planeReady", false))
  }

  // A member decided without a launch is held back in `pending_auto_start`
  // for a later start (with force when its group forced it).
  pure def held(st: State, m: int, force: bool): State =
    st.with("autoStart", st.autoStart.union(Set(m)))
      .with("autoForce", if (force) st.autoForce.union(Set(m)) else st.autoForce.exclude(Set(m)))

  // One member's turn in `decide_start_members`: (state, group, whether a
  // member was decided without launching its Start).
  pure def visit(acc: (State, Group, bool), m: int): (State, Group, bool) = {
    val st = acc._1
    val g = acc._2
    if (not(g.pending.contains(m))) acc
    else {
      val x = member(st, m)
      val force = g.force.contains(m)
      val requested = force or x.requested
      val g1 = g.with("pending", g.pending.exclude(Set(m)))
      if (not(x.created))
        // NotCreated: one that waits for a dependency starts once created.
        (if (not(x.failed) and requested) held(st, m, force) else st, g1, true)
      else if (not(requested)) (st, g1, true)                                   // NotRequested
      else if (not(x.bound)) (held(st, m, force), g1, true)                     // Blocked
      else if (not(readinessSatisfied(st, m))) (held(st, m, force), g1, true)   // Blocked
      else if (x.lifecycle == Running) (st, g1, true)                           // AlreadyRunning
      else if (starting(st, m)) (st, g1, true)                                  // Started (joined)
      else if (x.lifecycle == Failed) (st, g1, true)                            // Blocked: stop first
      else {
        val waiting = stoppedProducers(st, m)
        if (waiting.exists(p => g.pending.contains(p) or starting(st, p))) acc  // stays undecided
        else if (waiting == Set()) {
          val launched = launchStart(st, m)
          (launched, g1, acc._3 or member(launched, m).failed)                  // StartFailed decides it
        }
        else (held(st, m, force), g1, true)                                     // Blocked
      }
    }
  }

  // One pass, subscribers first.
  pure def pass(st: State, g: Group): (State, Group, bool) =
    range(0, N).foldl((st, g, false), (acc, k) => visit(acc, N - 1 - k))

  // `advance_start_group`: the passes over the members, then whether the
  // group is finished (`finish_start_group`).
  pure def advanceGroup(st: State, g: Group): (State, Group, bool) = {
    val decided =
      if (SINGLE_PASS) {
        val r = pass(st, g)
        (r._1, r._2)
      } else {
        val r = range(0, N + 1).foldl((st, g, true), (acc, _) =>
          if (acc._3) pass(acc._1, acc._2) else acc)
        (r._1, r._2)
      }
    val st1 = decided._1
    val g1 = decided._2
    val finished = g1.pending == Set() and g1.selected.forall(m => not(member(st1, m).startActive))
    (st1, g1, finished)
  }

  // `advance_start`: every group advances; a finished group is released.
  pure def advanceStart(st: State): (State, bool) =
    st.groups.foldl((st.with("groups", List()), false), (acc, g) => {
      val r = advanceGroup(acc._1, g)
      if (r._3) (r._1, true) else (r._1.with("groups", r._1.groups.append(r._2)), acc._2)
    })

  // `advance_additions`: a member whose readiness was confirmed becomes
  // Running; held-back members that may start now start in a new group
  // (forced ones first, as one group).
  pure def additions(st: State): State = {
    val promoted = MEMBERS.fold(st, (acc, m) => {
      val x = member(acc, m)
      if (x.lifecycle == Starting and x.processActive and x.planeReady)
        updMember(acc, m, y => y.with("lifecycle", Running))
      else acc
    })
    val eligible = promoted.autoStart.filter(m => and {
      member(promoted, m).created,
      not(member(promoted, m).failed),
      member(promoted, m).bound,
      not(conflicts(promoted, m)),
      stoppedProducers(promoted, m) == Set(),
      readinessSatisfied(promoted, m),
    })
    val force = eligible.exists(m => promoted.autoForce.contains(m))
    val ready = eligible.filter(m => promoted.autoForce.contains(m) == force)
    if (ready == Set()) promoted
    else beginStart(
      promoted.with("autoStart", promoted.autoStart.exclude(ready)).with("autoStartBegun", true),
      ready,
      if (force) ready else Set())
  }

  // One turn of the controller loop: additions, then the start groups;
  // when a group finished, the loop turns again before it waits for the
  // next event.
  pure def turn(st: State): State = {
    val r = advanceStart(additions(st))
    r._1.with("wake", r._2)
  }

  pure def fresh(st: State): State =
    st.with("launchedBehindProducer", Set())
      .with("launchedBeforeSubscribersReady", Set())
      .with("autoStartBegun", false)

  // ------------------------------------------------------------------
  // Initial state: a configuration and its first start group (`Graph::start`
  // selects every member, without force).
  // ------------------------------------------------------------------

  action init = {
    nondet rr = EDGES.powerset().oneOf()
    nondet ready = PRODUCERS.powerset().oneOf()
    nondet classes = setOfMaps(MEMBERS, CLASSES).oneOf()
    all {
      not(REFUSE_WAIT_CYCLES and hasWaitCycle(rr, ready)),
      s' = {
        requiresRunning: rr,
        readinessRequired: ready,
        members: MEMBERS.mapBy(m => initialMember(classes.get(m))),
        groups: List({ selected: MEMBERS, pending: MEMBERS, force: Set() }),
        autoStart: Set(),
        autoForce: Set(),
        wake: true,
        launchedBehindProducer: Set(),
        launchedBeforeSubscribersReady: Set(),
        autoStartBegun: false,
      },
    }
  }

  // ------------------------------------------------------------------
  // Steps
  // ------------------------------------------------------------------

  // The controller handles an event: it advances its work, then waits.
  action controllerTurn = all {
    s.wake,
    s' = turn(fresh(s)),
  }

  // A member's Start completes: Running and ready, or Starting until it
  // confirms readiness, with its Process running; or Failed.
  action startCompletes = {
    nondet m = MEMBERS.filter(x => member(s, x).startActive).oneOf()
    nondet ok = Set(true, false).oneOf()
    all {
      member(s, m).startActive,
      s' = {
        val s1 = fresh(s).with("wake", true)
        if (not(ok))
          updMember(s1, m, x => x.with("startActive", false).with("lifecycle", Failed).with("failed", true))
            .with("autoStart", s.autoStart.exclude(Set(m)))
        else if (member(s, m).class == ConfirmsReadiness)
          updMember(s1, m, x => x.with("startActive", false).with("processActive", true))
        else
          updMember(s1, m, x => x.with("startActive", false).with("processActive", true)
            .with("lifecycle", Running).with("planeReady", true))
      },
    }
  }

  // A member that needs confirmation confirms readiness
  // (`ComponentControl::ready`).
  action confirmReady = {
    nondet m = MEMBERS.oneOf()
    all {
      member(s, m).class == ConfirmsReadiness,
      member(s, m).lifecycle == Starting,
      member(s, m).processActive,
      not(member(s, m).planeReady),
      s' = updMember(fresh(s), m, x => x.with("planeReady", true)).with("wake", true),
    }
  }

  // A creation dependency arrives and the member is created.
  action creationCompletes = {
    nondet m = MEMBERS.oneOf()
    all {
      member(s, m).class == CreationWaits,
      not(member(s, m).created),
      s' = updMember(fresh(s), m, x => x.with("created", true)).with("wake", true),
    }
  }

  // A required connection of the member is bound.
  action bindingCompletes = {
    nondet m = MEMBERS.oneOf()
    all {
      member(s, m).class == Unbound,
      not(member(s, m).bound),
      s' = updMember(fresh(s), m, x => x.with("bound", true)).with("wake", true),
    }
  }

  // A user starts a member whose auto-start is disabled, with force.
  action explicitStart = {
    nondet m = MEMBERS.oneOf()
    all {
      member(s, m).class == AutoStartOff,
      not(member(s, m).requested),
      s' = beginStart(updMember(fresh(s), m, x => x.with("requested", true)), Set(m), Set(m)).with("wake", true),
    }
  }

  action step = any {
    controllerTurn,
    startCompletes,
    confirmReady,
    creationCompletes,
    bindingCompletes,
    explicitStart,
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  // No event is pending for the controller and no member's start is in
  // flight or awaiting its readiness confirmation. Creations, bindings and
  // explicit starts may never come.
  val idle = not(s.wake) and MEMBERS.forall(m => member(s, m).lifecycle != Starting)

  // A start group decides every member once nothing more is in flight: a
  // member behind a producer decided without a Start is decided too
  // (93ba98c33: "a start group decides the members behind a producer that
  // does not start").
  val groupsDecided = idle implies s.groups == List()

  // When the controller waits, an undecided member waits only behind a
  // `RequiresRunning` producer that is undecided in its group or starting.
  val undecidedOnlyBehindStartingProducer =
    not(s.wake) implies s.groups.foldl(true, (ok, g) => ok and g.pending.forall(m =>
      stoppedProducers(s, m).exists(p => g.pending.contains(p) or starting(s, p))))

  // "Starting a component whose RequiresRunning producer is stopped ... does
  // not start that producer ... the component lists the producer in
  // waiting_for and starts when the producer starts": no Start is launched
  // while a `RequiresRunning` producer does not run.
  val noStartBehindStoppedProducer = s.launchedBehindProducer == Set()

  // `require_downstream_ready` "gates a producer's startup on its
  // subscribers": no Start of such a producer is launched before every
  // subscriber is ready.
  val noStartBeforeSubscribersReady = s.launchedBeforeSubscribersReady == Set()

  // What a member that does not run waits for, directly.
  pure def waitsOn(st: State, m: int): Set[int] =
    stoppedProducers(st, m).union(
      if (st.readinessRequired.contains(m)) subscribersOf(m).filter(d => not(member(st, d).planeReady))
      else Set())

  // A cause outside the start: not created, not requested, a binding
  // missing, or a failed start.
  pure def blockedByCause(st: State, m: int): bool = {
    val x = member(st, m)
    not(x.created) or not(x.requested) or not(x.bound) or x.lifecycle == Failed
  }

  pure def waitClosure(st: State, m: int): Set[int] =
    range(0, N).foldl(waitsOn(st, m), (c, _) => c.union(c.fold(Set(), (u, x) => u.union(waitsOn(st, x)))))

  // Once nothing more is in flight, every member runs, or is held back by a
  // cause outside the start, or waits (transitively) for a member that is:
  // no member waits only for members that wait for it.
  val activationProgress =
    idle implies MEMBERS.forall(m =>
      member(s, m).lifecycle == Running
        or blockedByCause(s, m)
        or waitClosure(s, m).exists(x => blockedByCause(s, x)))

  // Witnesses: the model reaches each situation these deny.
  val witnessNoMemberHeldBehindProducer =
    not(idle and s.autoStart.exists(m => stoppedProducers(s, m) != Set()))
  val witnessNoHeldMemberStarted = not(s.autoStartBegun)
  val witnessNoTransitiveWait =
    not(idle and MEMBERS.exists(m => member(s, m).lifecycle != Running and not(blockedByCause(s, m))))
  val witnessNoReadinessGatedProducerRunning =
    not(s.readinessRequired.exists(m => member(s, m).lifecycle == Running))
  val witnessNoRunningSubscriberOfRequiredProducer =
    not(s.requiresRunning.exists(e => member(s, e._2).lifecycle == Running))
}

// ---------------------------------------------------------------------
// Instances
// ---------------------------------------------------------------------

// Current behaviour, for definitions (R1 applies): a producer, a continuous
// model and a reaction in a chain.
// check: start_group_current invariant groupsDecided holds
// check: start_group_current invariant undecidedOnlyBehindStartingProducer holds
// check: start_group_current invariant noStartBehindStoppedProducer holds
// check: start_group_current invariant noStartBeforeSubscribersReady holds
// check: start_group_current invariant activationProgress holds
// check: start_group_current invariant witnessNoMemberHeldBehindProducer violated -- witness
// check: start_group_current invariant witnessNoHeldMemberStarted violated -- witness
// check: start_group_current invariant witnessNoTransitiveWait violated -- witness
// check: start_group_current invariant witnessNoReadinessGatedProducerRunning violated -- witness
// check: start_group_current invariant witnessNoRunningSubscriberOfRequiredProducer violated -- witness
module start_group_current {
  import start_group(
    SINGLE_PASS = false,
    REFUSE_WAIT_CYCLES = true,
    N = 3,
    EDGES = Set((0, 1), (1, 2))
  ).*
}

// The behaviour before 93ba98c33: one pass per advance.
// check: start_group_single_pass invariant groupsDecided violated -- 93ba98c33
// check: start_group_single_pass invariant undecidedOnlyBehindStartingProducer violated -- 93ba98c33
// check: start_group_single_pass invariant noStartBehindStoppedProducer holds
module start_group_single_pass {
  import start_group(
    SINGLE_PASS = true,
    REFUSE_WAIT_CYCLES = true,
    N = 3,
    EDGES = Set((0, 1), (1, 2))
  ).*
}

// Current behaviour through the graph API, which does not apply R1: a
// producer with two subscribers.
// check: start_group_current_unchecked invariant groupsDecided holds
// check: start_group_current_unchecked invariant noStartBehindStoppedProducer holds
// check: start_group_current_unchecked invariant noStartBeforeSubscribersReady holds
// check: start_group_current_unchecked invariant activationProgress violated -- witness: opposing requirements deadlock (a producer that requires downstream readiness and a subscriber that requires it running); R1 refuses such a definition
module start_group_current_unchecked {
  import start_group(
    SINGLE_PASS = false,
    REFUSE_WAIT_CYCLES = false,
    N = 3,
    EDGES = Set((0, 1), (0, 2))
  ).*
}
