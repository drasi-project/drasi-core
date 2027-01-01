// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// Component state: the twelve states of a component of the graph, the
// transitions between them, the requests and hooks that are valid in each
// state, what a component depends on, the graph's own retries, and the
// graph's change status.
//
// This model states the design that DrasiLib is to follow. It was not
// derived from DrasiLib's code, and DrasiLib differs from it today (see
// "Where DrasiLib differs today" below). `graph_topology.qnt` states what a
// component waits for before it can be built or started, and what the graph
// reports about a definition. `mcg.qnt` and `lcg.qnt` state how data flows
// between components, and `graph_flow.qnt` has the states of this model and
// that flow together. This model has no data on its connections.
//
// What it describes:
// - P1. `ComponentState`: one state for each component, in place of the pair
//   of `RealizationState` and `ComponentLifecycle`
//   (lib/src/graph/component/lifecycle.rs). The state says where the
//   component is. The record beside it holds the rest: whether the component
//   is to run, a failure and its `FailureDisposition`, and what the graph
//   still has to do with it. Health is not part of the state. Pending means
//   that the component cannot be built, and Blocked means that it is built
//   and a part that it connects to is missing or does not fit.
// - P2. The six `Component` hooks (lib/src/graph/component/contract.rs:
//   `initialize`, `start`, `pause`, `resume`, `stop`, `dispose`), with
//   `StopMode`, `DisposeReason` and `StateIntent`
//   (components/contracts/src/component/lifecycle.rs). The graph calls a hook
//   only in the states that `VALID_CALLS` lists, and a component moves only
//   along `TRANSITIONS`.
// - P3. The graph decides the state, not the component. A component runs the
//   hook it is given and returns success or an error. A failure of a started
//   component runs `stop` at once (`StopMode::Abort`), so Failed is a state
//   at rest. A node is deleted only from Disposing, which it enters only from
//   a state at rest. A component at rest (Stopped or Blocked) becomes Failed
//   directly, with no hook, in two cases of a change of a host: its object
//   refuses a new setting (`drasilib_unit.qnt`, rule U4), or a put-back gives
//   it its damaged object back (`unit_change.qnt`, rule H3). `TRANSITIONS`
//   has the two changes of state. No step of this model makes them, because
//   it has no change of a host.
// - P4. Dependencies. A component depends on the resources the graph provides
//   for it, and on the presence in the graph of the components it takes input
//   from. It never depends on a component that takes input from it. A
//   component can start when every producer it takes input from is in the
//   graph and is not leaving it (P5). What a producer does is not a
//   dependency: a producer that is not built, has stopped or has failed
//   changes nothing in the state of a component that takes input from it.
//   That component stays as it is, and may be Running before its producer is:
//   `mcg.qnt` and `lcg.qnt` say that it waits for its data.
// - P5. A producer that leaves the graph. Each started component that takes
//   input from it finishes its work (`stop` with `StopMode::Drain`), is
//   stopped, and is Blocked. This holds from the moment the removal of the
//   producer begins, and also while the removal waits for a clean-up that
//   failed. The component starts again when the producer is in the graph
//   again.
// - P6. A resource. A component built with a resource is disposed before the
//   resource is released, and waits in Pending. The resource stands for any
//   part that a component is built with and that the graph can lose: a store,
//   a provider, or the plugin of its kind (`graph_topology`, rule T2). The
//   graph releases the resource only when no object built with it is left. So
//   a user whose clean-up waits for a person holds the resource, and every
//   other user waits in Pending for it. The user that holds it can be a
//   subscriber of one that waits. This is the one way in which a subscriber
//   holds back its producer: through a resource that they share, never
//   through their connection. The answer to "what needs fixing" names the
//   component that holds the resource.
// - P7. A connection that does not fit (MISFITS; `graph_topology`, rule T2).
//   The graph accepts it. The subscriber cannot start and is Blocked, and its
//   producer is not held back.
// - P8. Retries. `RETRY_LIMIT` is the general setting for the number of
//   retries. The graph retries a retryable failure of a creation or of a
//   started component by itself, up to the limit, on the same object; the
//   count starts again at a request and after a time of running without a
//   failure. A `stop` or `dispose` hook that fails is tried again, up to the
//   limit; the component stays in Stopping or Disposing, and after the limit
//   it waits for a retry request. The clean-up of a failed creation follows
//   the same rule: the component stays in Creating until the half-built
//   object is disposed, and then it is CreationFailed.
// - P9. Requests. A request is valid only in the states its action names, and
//   every other request is refused. A request for what is already so is
//   valid, calls no hook and changes nothing: a start for a component that
//   starts or runs, or that is at rest (Stopped or Blocked) or not built yet
//   and is to run already, and a stop for a component that is at rest or not
//   built yet and is not to run. A start that comes while the component drains
//   or stops is not such a request, and neither is a start for a component
//   that is leaving the graph. A start or a stop request for a component that
//   cannot start yet (Blocked), or whose object is not built yet (Pending,
//   Creating), calls no hook: it records whether the component is to run.
//   After a failed creation neither is valid: the request there is to create
//   again. A stop request for a failed component whose object is damaged
//   replaces the object and leaves the component Stopped.
// - P10. Saved state. A component's saved state is kept through every stop,
//   failure, replacement and shutdown. Only the removal of its node erases
//   it.
// - P11. A node that waits for its change. A change that is applied as a
//   whole (`drasilib_unit.qnt`, rule U5) adds the node of a new component at
//   once, and the graph does not build the object of that node before the
//   change is applied. The node is Pending, and the reason is "waits for its
//   change". The graph takes no step for it by itself: the request that
//   applies the change lets the graph build the object, and a removal takes
//   the node away. The wait is explained, and it is not in the list of what
//   needs fixing: the change that owns the node ends it. The node waits for
//   nothing else. A producer that is absent or a resource that is not there
//   is a cause for it only after its change is applied. For a component that
//   takes input from it, such a node is not in the graph yet: that component
//   is Blocked until the change is applied, so a change that is withdrawn has
//   started and stopped nothing.
// - P12. `GraphStatus`: the graph's change status, derived from its
//   components: Changing or Settled. It says only whether the graph still has
//   a step of its own to take. It does not say that the graph works: a
//   Settled graph can have components that do not run. It is beside
//   `GraphState` (lib/src/graph/engine/snapshot.rs), which this model does
//   not cover.
// - P13. What needs fixing. The graph can say, for every component that does
//   not run, why: a problem at the component itself, a producer of it that is
//   not in the graph or is leaving it, or a component that holds the resource
//   it waits for (`causesOf`). Each problem names the request that fixes it,
//   and that request is valid in the component's state. While the removal of a
//   producer waits for a clean-up that failed, the cause of a component after
//   it is that clean-up, and the request is to clean up again. A component
//   that takes input from another is never a cause through that connection. A
//   component that runs and gets no data, because a producer of it has stopped
//   or failed, has no cause here: `graph_flow.qnt` names what it waits for.
//   The causes that need a person or a change from outside are a list
//   (`needsFixing`), not a status of the graph. Each entry names the
//   components that it holds back (`heldBack`). A component that is started
//   has no cause and is in no entry, so a problem in one part of the graph
//   says nothing about a part that runs.
// - P14. Shutdown. After a shutdown, once nothing is in progress, no object
//   is left, apart from one whose clean-up waits for a retry request.
//
// Where DrasiLib differs today:
// - A failure of a producer puts a failure on its dependents, across the
//   connections whose policy has `propagate_failure`: each goes through
//   Stopping and is Failed. With `fence_producer_on_failure` a failure of a
//   subscriber stops its producer (`propagate`,
//   lib/src/graph/engine/controller/stop.rs). In this design a failure of a
//   component changes the state of no other component.
// - A producer that does not run holds back a start across a connection
//   with `ActivationCoupling::RequiresRunning` (`decide_start_members`,
//   controller/start.rs). In this design a producer that is in the graph
//   never holds back a start. When a removal leaves a producer waiting
//   (source `orders` removed, continuous query `big-orders` Blocked), a
//   results view of that producer is published as Stopped with nothing in
//   `waiting_for`, and the list of what needs fixing names the view as held
//   back (the test
//   `a_query_whose_source_is_removed_waits_and_then_reads_only_the_new_source`,
//   lib/tests/management/drasilib_api.rs). In this design the view is
//   started, because `big-orders` is in the graph.
// - A removal of a producer through DrasiLib (a definition, a merge, a
//   removal request, a host's change) leaves each subscriber that stays
//   waiting for it; `graph_topology.qnt` lists the removals that are still
//   refused. A removal through the graph's own interface is refused, or
//   removes the subscriber too (`RemovalPolicy`,
//   controller/reconcile/preview.rs).
// - A producer can wait for its subscribers: one whose subscriber sets
//   `waitForSubscribers` reports ready only when that subscriber is ready
//   (`require_downstream_ready`), and one whose description has
//   `starts_after_subscribers` starts only after they have started (`Wait`,
//   components/contracts/src/component/compatibility.rs). In this design
//   the state of a producer never depends on a component that takes input
//   from it.
// - A connection that does not fit is a terminal Binding failure of the
//   subscriber (`GraphError::Incompatible`, lib/src/graph/engine/error.rs),
//   not a wait.
// - A request for what is already so is refused, with the answer that nothing
//   is needed (`Fix::NotNeeded`): a start for a component that starts or runs
//   (`DrasiLib::start_component`, lib/src/lib_core/api.rs), and a stop for one
//   that is at rest or not built yet and is not to run
//   (`Runtime::stop_component`, lib/src/graph/runtime.rs;
//   `HandleRequest::validate`, controller/handle_requests.rs). Read in the
//   code on 2026-12-31.
//
// The environment is the component, an abstract implementation of its role's
// trait: a creation or a hook may succeed or fail, a started component may
// fail at any time, and a failure is retryable or terminal and may damage the
// object (a panic or an interrupted hook). The configuration owner adds,
// replaces and removes components, removes and provides the resource, and
// shuts the graph down. Users start, stop and retry components. A change to
// the graph pauses, resumes and restarts them.
//
// The inputs have no cycle: the graph refuses a cycle of connections
// (`dependency_order`, lib/src/graph/engine/validation.rs).
//
// Abstracted away: data, ports and bindings (why a connection does not
// fit, and a connection that fits at one time and not at another); a
// resource that is present and
// does not fit; more than one resource; time (a retry
// may come at any later step, so the growing delay between retries does not
// appear, and neither does the length of the time without a failure after
// which the retry count starts again); health; readiness confirmation (a component is ready when its
// start completes); the content of an update (an update in place leaves the
// state as it is, so it does not appear, and neither does one that a
// component at rest refuses; a restart is the update that needs
// a stop; a replacement is the update that needs a new object); a reset,
// which erases the component's own state; the order in which a shutdown or
// a removal of several components stops them; `GraphState`; a process
// restart.
//
// Enumerations are strings named as in DrasiLib (`pure val Running =
// "Running"`). This keeps the model's types small, which keeps its
// translation for TLC fast.
//
// Bounds: N components, MAX_REQUESTS requests and MAX_FAULTS failures of
// creations, hooks and started components, fixed by the instances at the end
// of the file. A request for what is already so (P9) is not counted: it leads
// to no new state of a component.

module component_state {
  // ------------------------------------------------------------------
  // Constants
  // ------------------------------------------------------------------

  // Components 0..N-1, and the inputs between them: (producer, subscriber)
  // says that the subscriber takes input from the producer.
  const N: int
  const INPUTS: Set[(int, int)]
  // The connections that do not fit: what the subscriber requires of the
  // connection is not provided. The graph accepts such a connection, and the
  // subscriber cannot start (`graph_topology.qnt`, rule T2).
  const MISFITS: Set[(int, int)]
  // The components that are built with the one resource of the model.
  const USES: Set[int]
  // The components that are to run as soon as they are built
  // (`LifecyclePolicy::auto_start`).
  const AUTO_START: Set[int]
  // The general setting for the number of retries: how often the graph tries
  // a failed creation or start again by itself, and how often it tries a
  // failed `stop` or `dispose` again.
  const RETRY_LIMIT: int
  // Requests of the configuration owner and of users, apart from additions
  // and from requests for what is already so.
  const MAX_REQUESTS: int
  // Failures of creations, of hooks and of started components.
  const MAX_FAULTS: int

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  // The state of a component. NotInGraph is not one of the twelve: the graph
  // has no node for the component.
  type ComponentState = str
  pure val NotInGraph: ComponentState = "NotInGraph"
  pure val Pending: ComponentState = "Pending"
  pure val Creating: ComponentState = "Creating"
  pure val Blocked: ComponentState = "Blocked"
  pure val CreationFailed: ComponentState = "CreationFailed"
  pure val Stopped: ComponentState = "Stopped"
  pure val Starting: ComponentState = "Starting"
  pure val Running: ComponentState = "Running"
  pure val Quiescing: ComponentState = "Quiescing"
  pure val Quiesced: ComponentState = "Quiesced"
  pure val Stopping: ComponentState = "Stopping"
  pure val Failed: ComponentState = "Failed"
  pure val Disposing: ComponentState = "Disposing"

  // Active: the component is started. Its `start` was called, and its
  // `stop` was not.
  pure val ACTIVE: Set[ComponentState] = Set(Starting, Running, Quiescing, Quiesced)
  // An initialized object exists.
  pure val WITH_OBJECT: Set[ComponentState] = ACTIVE.union(Set(Blocked, Stopped, Stopping, Failed))
  // No initialized object exists.
  pure val WITHOUT_OBJECT: Set[ComponentState] = Set(NotInGraph, Pending, Creating, CreationFailed)

  type FailureDisposition = str
  pure val NoFailure: FailureDisposition = ""
  pure val Retryable: FailureDisposition = "Retryable"
  pure val Terminal: FailureDisposition = "Terminal"

  type DisposeReason = str
  pure val NoRetirement: DisposeReason = ""
  pure val Shutdown: DisposeReason = "Shutdown"
  pure val Removal: DisposeReason = "Removal"
  pure val Replacement: DisposeReason = "Replacement"
  pure val InitializationFailure: DisposeReason = "InitializationFailure"

  type ResourceRealization = str
  pure val Created: ResourceRealization = "Created"
  pure val Released: ResourceRealization = "Released"

  // The hooks. `Initialize` stands for the factory's construction and the
  // `initialize` hook together.
  type Hook = str
  pure val Initialize: Hook = "initialize"
  pure val StartHook: Hook = "start"
  pure val Pause: Hook = "pause"
  pure val Resume: Hook = "resume"
  pure val StopHook: Hook = "stop"
  pure val DisposeHook: Hook = "dispose"

  // `StopMode`, the argument of a `stop` call.
  pure val Drain: str = "Drain"
  pure val Abort: str = "Abort"

  type GraphStatus = str
  pure val Changing: GraphStatus = "Changing"
  pure val Settled: GraphStatus = "Settled"

  // The node of a component: its state and the record beside it.
  type Component = {
    state: ComponentState,
    // An initialized object exists.
    object: bool,
    // The component is to run. An addition sets it from AUTO_START, a start
    // request sets it and a stop request clears it.
    toRun: bool,
    // The failure on record, and whether it damaged the object (a panic or an
    // interrupted hook): a damaged object is never started again.
    failure: FailureDisposition,
    damaged: bool,
    // The retries of a failed creation or start that the graph has made by
    // itself since the last success or request.
    retries: int,
    // The retries of the `stop` or `dispose` in progress, and whether they
    // are used up: the component then waits for a retry request.
    cleanups: int,
    stalled: bool,
    // It was ready in this run.
    ready: bool,
    // The node waits for its change: a change that is not applied yet added
    // it, and the graph does not build its object.
    awaitsChange: bool,
    // The dispose that is wanted, and the reason of the dispose in progress.
    retire: DisposeReason,
    reason: DisposeReason,
    // Ghosts: an object was built for this node, and the component's saved
    // state exists.
    built: bool,
    saved: bool,
  }

  // A hook call. `arg` is the `StopMode` of a stop and the `DisposeReason`
  // of a dispose.
  type Call = { component: int, hook: Hook, from: ComponentState, arg: str }

  type Components = int -> Component

  type State = {
    components: Components,
    // The resource, and whether the graph is releasing it: it disposes the
    // components built with it first.
    resource: ResourceRealization,
    resourceLeaving: bool,
    shutdown: bool,
    requests: int,
    faults: int,
    // Monitors of the last step: each component's state before it, and the
    // hooks the graph called in it.
    before: int -> ComponentState,
    calls: Set[Call],
    // For the checks only: the rules that a step broke. No action reads it,
    // and it is always empty in this model.
    broken: Set[str],
  }

  var s: State

  // ------------------------------------------------------------------
  // The rules as tables
  // ------------------------------------------------------------------

  // Every transition a component can make.
  pure val TRANSITIONS: Set[(ComponentState, ComponentState)] = Set(
    (NotInGraph, Pending),        // added
    (Pending, Creating),          // create
    (Pending, Disposing),         // removed before it was built
    (Creating, Stopped),          // built, can start
    (Creating, Blocked),          // built, dependency missing
    (Creating, CreationFailed),   // creation fails
    (CreationFailed, Creating),   // create again
    (CreationFailed, Disposing),  // removed
    (Blocked, Stopped),           // dependency met
    (Blocked, Disposing),         // dispose
    (Blocked, Failed),            // new setting refused, or damaged object put back
    (Stopped, Blocked),           // dependency lost
    (Stopped, Starting),          // start
    (Stopped, Disposing),         // dispose
    (Stopped, Failed),            // new setting refused, or damaged object put back
    (Starting, Running),          // ready
    (Starting, Quiescing),        // pause
    (Starting, Quiesced),         // held
    (Starting, Stopping),         // stop, failure or dependency lost
    (Running, Quiescing),         // pause
    (Running, Quiesced),          // held
    (Running, Stopping),          // stop, failure or dependency lost
    (Quiescing, Quiesced),        // at a boundary
    (Quiescing, Running),         // withdrawn
    (Quiescing, Starting),        // withdrawn before it was ready
    (Quiescing, Stopping),        // stop, failure or dependency lost
    (Quiesced, Running),          // resume
    (Quiesced, Starting),         // resume before it was ready
    (Quiesced, Stopping),         // stop, failure or dependency lost
    (Stopping, Stopped),          // stopped
    (Stopping, Blocked),          // stopped, dependency missing
    (Stopping, Failed),           // stopped after a failure
    (Failed, Starting),           // start again
    (Failed, Stopped),            // stop request
    (Failed, Blocked),            // stop request, dependency missing
    (Failed, Disposing),          // dispose
    (Disposing, NotInGraph),      // removed
    (Disposing, Pending),         // replaced or shut down
  )

  // Every state in which the graph may call a hook.
  pure val VALID_CALLS: Set[(Hook, ComponentState)] = Set(
    (Initialize, Pending), (Initialize, CreationFailed),
    (StartHook, Stopped), (StartHook, Failed),
    (Pause, Starting), (Pause, Running),
    (Resume, Quiesced),
    (StopHook, Starting), (StopHook, Running), (StopHook, Quiescing), (StopHook, Quiesced),
    (StopHook, Stopping),          // another attempt
    (DisposeHook, Blocked), (DisposeHook, Stopped), (DisposeHook, Failed),
    (DisposeHook, Creating),       // the clean-up of a failed initialization
    (DisposeHook, Disposing),      // another attempt
  )

  // ------------------------------------------------------------------
  // Helpers
  // ------------------------------------------------------------------

  pure val COMPONENTS: Set[int] = 0.to(N - 1)

  pure def producersOf(c: int): Set[int] = INPUTS.filter(e => e._2 == c).map(e => e._1)

  // (a, c): `c` takes input from `a`, directly or through other components.
  pure val UPSTREAM: Set[(int, int)] =
    range(0, N).foldl(INPUTS, (closure, _) =>
      closure.union(tuples(closure, closure).filter(p => p._1._2 == p._2._1).map(p => (p._1._1, p._2._2))))

  pure val NO_COMPONENT: Component = {
    state: NotInGraph, object: false, toRun: false, failure: NoFailure, damaged: false,
    retries: 0, cleanups: 0, stalled: false, ready: false, awaitsChange: false,
    retire: NoRetirement, reason: NoRetirement, built: false, saved: false,
  }

  pure def isActive(x: ComponentState): bool = ACTIVE.contains(x)

  // P5: the removal of the component has begun. From the request on, `retire`
  // says so until the node is deleted, also while the removal waits for a
  // clean-up that failed.
  pure def isLeaving(x: Component): bool = x.retire == Removal

  // The component is a part of the graph as it is applied: its node is in
  // the graph, does not wait for its change and is not leaving.
  pure def isPresent(x: Component): bool = x.state != NotInGraph and not(x.awaitsChange) and not(isLeaving(x))

  // Every producer the component takes input from is present, and every
  // connection from them fits. What a producer does is not asked: it may be
  // not built yet, stopped or failed.
  pure def canStart(m: Components, c: int): bool =
    producersOf(c).forall(p => isPresent(m.get(p)) and not(MISFITS.contains((p, c))))

  // The component is active and a producer it takes input from has left the
  // graph, or its removal has begun.
  pure def lostInput(m: Components, c: int): bool =
    isActive(m.get(c).state) and producersOf(c).exists(p => not(isPresent(m.get(p))))

  // How a `stop` is told to stop: abort after a failure, otherwise drain.
  pure def stopMode(x: Component): str = if (x.failure != NoFailure) Abort else Drain

  pure def call(c: int, hook: Hook, from: ComponentState, arg: str): Call =
    { component: c, hook: hook, from: from, arg: arg }

  pure def stopping(x: Component): Component =
    { ...x, state: Stopping, cleanups: 0, stalled: false }

  // What the graph does at once when components have changed. It stops each
  // active component that lost an input: the component finishes its work.
  // Then it records which components that are not started can start: Stopped
  // if every producer is present and every connection fits, Blocked if not.
  pure def settle(m: Components): Components = {
    val m1 = COMPONENTS.mapBy(c => if (lostInput(m, c)) stopping(m.get(c)) else m.get(c))
    COMPONENTS.mapBy(c => {
      val x = m1.get(c)
      if (x.state == Stopped and not(canStart(m1, c))) { ...x, state: Blocked }
      else if (x.state == Blocked and canStart(m1, c)) { ...x, state: Stopped }
      else x
    })
  }

  pure def settleCalls(m: Components): Set[Call] =
    COMPONENTS.filter(c => lostInput(m, c)).map(c => call(c, StopHook, m.get(c).state, Drain))

  // The state after a step that changed the components to `m` and called
  // `calls`.
  pure def after(st: State, m: Components, calls: Set[Call]): State =
    { ...st,
      components: settle(m),
      calls: calls.union(settleCalls(m)),
      before: COMPONENTS.mapBy(c => st.components.get(c).state) }

  pure def spendRequest(st: State): State = { ...st, requests: st.requests + 1 }
  pure def spendFault(st: State): State = { ...st, faults: st.faults + 1 }

  // The node after its object was disposed.
  pure def disposed(x: Component): Component =
    if (x.reason == Removal) NO_COMPONENT
    else { ...NO_COMPONENT, state: Pending, toRun: x.toRun, built: x.built, saved: x.saved,
           retire: if (x.retire == Removal) Removal else NoRetirement }

  def comp(c: int): Component = s.components.get(c)

  def withComponent(c: int, x: Component): Components = s.components.set(c, x)

  def mayRequest: bool = s.requests < MAX_REQUESTS and not(s.shutdown)

  def resourceReady(c: int): bool =
    USES.contains(c) implies (s.resource == Created and not(s.resourceLeaving))

  // The steps the graph takes by itself.
  def canCreate(c: int): bool = and {
    comp(c).state == Pending,
    not(comp(c).awaitsChange),
    comp(c).retire == NoRetirement,
    not(s.shutdown),
    resourceReady(c),
  }

  def canCreateAgain(c: int): bool = and {
    comp(c).state == CreationFailed,
    comp(c).failure == Retryable,
    comp(c).retries < RETRY_LIMIT,
    comp(c).retire == NoRetirement,
    not(s.shutdown),
    resourceReady(c),
  }

  def canAutoStart(c: int): bool = and {
    comp(c).state == Stopped,
    comp(c).toRun,
    comp(c).retire == NoRetirement,
    not(s.shutdown),
  }

  def canRetryStart(c: int): bool = and {
    comp(c).state == Failed,
    not(comp(c).damaged),
    comp(c).failure == Retryable,
    comp(c).toRun,
    comp(c).retries < RETRY_LIMIT,
    canStart(s.components, c),
    comp(c).retire == NoRetirement,
    not(s.shutdown),
  }

  def canBeginDispose(c: int): bool = and {
    comp(c).retire != NoRetirement,
    or {
      Set(Blocked, Stopped, Failed).contains(comp(c).state),
      comp(c).retire == Removal and Set(Pending, CreationFailed).contains(comp(c).state),
    },
  }

  def canFinishErase(c: int): bool = comp(c).state == Disposing and not(comp(c).object)

  def canReleaseResource: bool = and {
    s.resourceLeaving,
    USES.forall(c => not(comp(c).object) and comp(c).state != Creating),
  }

  // The states in which each request that fixes a problem is valid. The
  // request actions below use them.
  def validAdd(c: int): bool = comp(c).state == NotInGraph
  def validStart(c: int): bool = and {
    comp(c).state == Stopped,
    not(comp(c).toRun),
    comp(c).retire == NoRetirement,
  }
  def validStartAgain(c: int): bool = and {
    comp(c).state == Failed,
    not(comp(c).damaged),
    canStart(s.components, c),
    comp(c).retire == NoRetirement,
  }
  def validStartDamaged(c: int): bool = and {
    comp(c).state == Failed,
    comp(c).damaged,
    comp(c).retire == NoRetirement,
  }
  def validStartBlocked(c: int): bool = and {
    comp(c).state == Blocked,
    not(comp(c).toRun),
    comp(c).retire == NoRetirement,
  }
  // A start or a stop request before the object is built records whether
  // the component is to run.
  def validStartUnbuilt(c: int): bool = and {
    Set(Pending, Creating).contains(comp(c).state),
    not(comp(c).toRun),
    comp(c).retire == NoRetirement,
  }
  def validStopUnbuilt(c: int): bool = and {
    Set(Pending, Creating).contains(comp(c).state),
    comp(c).toRun,
    comp(c).retire == NoRetirement,
  }
  // A stop request for a failed component whose object is damaged.
  def validStopDamaged(c: int): bool = and {
    comp(c).state == Failed,
    comp(c).damaged,
    comp(c).retire == NoRetirement,
  }
  // P9: what the request asks for is so already. A start request for a
  // component that starts or runs, or that is at rest or not built yet and is
  // to run already: the graph starts it when it can. A component that is
  // leaving the graph will not run.
  def validStartStarted(c: int): bool = and {
    Set(Starting, Running, Pending, Creating, Blocked, Stopped).contains(comp(c).state),
    comp(c).toRun,
    not(isLeaving(comp(c))),
  }
  // A stop request for a component that is at rest or not built yet, and is
  // not to run.
  def validStopNotToRun(c: int): bool = and {
    Set(Pending, Creating, Blocked, Stopped).contains(comp(c).state),
    not(comp(c).toRun),
  }
  def validCreateAgain(c: int): bool = and {
    comp(c).state == CreationFailed,
    comp(c).retire == NoRetirement,
    resourceReady(c),
  }
  def validCleanupAgain(c: int): bool = comp(c).stalled
  // The request that applies the change of a node that waits for it.
  def validApplyChange(c: int): bool = comp(c).state == Pending and comp(c).awaitsChange
  def validAddResource: bool = s.resource == Released

  // ------------------------------------------------------------------
  // Initial state: an empty graph and its resource.
  // ------------------------------------------------------------------

  action init = s' = {
    components: COMPONENTS.mapBy(_ => NO_COMPONENT),
    resource: Created,
    resourceLeaving: false,
    shutdown: false,
    requests: 0,
    faults: 0,
    before: COMPONENTS.mapBy(_ => NotInGraph),
    calls: Set(),
    broken: Set(),
  }

  // ------------------------------------------------------------------
  // Steps of the graph
  // ------------------------------------------------------------------

  // create: the graph builds a component when all it needs to be built is
  // there.
  action create = {
    nondet c = COMPONENTS.oneOf()
    all {
      canCreate(c),
      s' = after(s, withComponent(c, { ...comp(c), state: Creating }), Set(call(c, Initialize, Pending, ""))),
    }
  }

  // create again: the graph's own retry of a retryable creation failure.
  action createAgain = {
    nondet c = COMPONENTS.oneOf()
    all {
      canCreateAgain(c),
      s' = after(s,
        withComponent(c, { ...comp(c), state: Creating, failure: NoFailure, retries: comp(c).retries + 1 }),
        Set(call(c, Initialize, CreationFailed, ""))),
    }
  }

  // start: the graph starts a component that is to run.
  action autoStart = {
    nondet c = COMPONENTS.oneOf()
    all {
      canAutoStart(c),
      s' = after(s, withComponent(c, { ...comp(c), state: Starting }), Set(call(c, StartHook, Stopped, ""))),
    }
  }

  // start again: the graph's own retry of a retryable failure, on the same
  // object.
  action retryStart = {
    nondet c = COMPONENTS.oneOf()
    all {
      canRetryStart(c),
      s' = after(s,
        withComponent(c, { ...comp(c), state: Starting, failure: NoFailure, retries: comp(c).retries + 1 }),
        Set(call(c, StartHook, Failed, ""))),
    }
  }

  // dispose: the graph begins a dispose that is wanted, from a state at
  // rest. A node without an object has no hook to call: the graph erases what
  // is kept for it.
  action beginDispose = {
    nondet c = COMPONENTS.oneOf()
    all {
      canBeginDispose(c),
      s' = after(s,
        withComponent(c, { ...comp(c), state: Disposing, reason: comp(c).retire, cleanups: 0, stalled: false }),
        if (comp(c).object) Set(call(c, DisposeHook, comp(c).state, comp(c).retire)) else Set()),
    }
  }

  // removed: the erasure for a node without an object is complete.
  action eraseCompletesOf(c: int): bool = all {
    canFinishErase(c),
    s' = after(s, withComponent(c, NO_COMPONENT), Set()),
  }

  action eraseCompletes = {
    nondet c = COMPONENTS.oneOf()
    eraseCompletesOf(c)
  }

  // The graph releases the resource once no object built with it is left.
  action releaseResource = all {
    canReleaseResource,
    s' = { ...after(s, s.components, Set()), resource: Released, resourceLeaving: false },
  }

  // ------------------------------------------------------------------
  // Steps of the components
  // ------------------------------------------------------------------

  // The clean-up of a failed creation is in progress: the graph disposes the
  // half-built object.
  pure def cleansUpCreation(x: Component): bool =
    x.state == Creating and x.reason == InitializationFailure

  // The node after a creation failed and nothing of its object is left.
  pure def creationFailed(x: Component): Component =
    { ...x, state: CreationFailed, reason: NoRetirement, cleanups: 0, stalled: false,
      retire: if (x.retire == Removal) Removal else NoRetirement }

  // The factory and `initialize` return. After a failure with no object
  // built, the component is CreationFailed. If an object was built, the
  // graph disposes it with `DisposeReason::InitializationFailure`, and the
  // component stays in Creating until that clean-up returns.
  action creationReturns = {
    nondet c = COMPONENTS.oneOf()
    nondet outcome = Set(NoFailure, Retryable, Terminal).oneOf()
    nondet objectBuilt = Set(true, false).oneOf()
    all {
      comp(c).state == Creating,
      not(cleansUpCreation(comp(c))),
      outcome != NoFailure implies s.faults < MAX_FAULTS,
      outcome == NoFailure implies objectBuilt,
      s' = if (outcome == NoFailure)
          after(s, withComponent(c, { ...comp(c), state: Stopped, object: true, built: true, saved: true, retries: 0 }), Set())
        else if (objectBuilt)
          spendFault(after(s,
            withComponent(c, { ...comp(c), failure: outcome, reason: InitializationFailure, cleanups: 0, stalled: false }),
            Set(call(c, DisposeHook, Creating, InitializationFailure))))
        else
          spendFault(after(s, withComponent(c, creationFailed({ ...comp(c), failure: outcome })), Set())),
    }
  }

  // The clean-up of a failed creation returned: nothing of the object is
  // left.
  action creationCleanupReturns = {
    nondet c = COMPONENTS.oneOf()
    all {
      cleansUpCreation(comp(c)),
      not(comp(c).stalled),
      s' = after(s, withComponent(c, creationFailed(comp(c))), Set()),
    }
  }

  // The clean-up of a failed creation fails or times out. The component
  // stays in Creating and the graph tries again, up to the limit.
  action creationCleanupFails = {
    nondet c = COMPONENTS.oneOf()
    all {
      cleansUpCreation(comp(c)),
      not(comp(c).stalled),
      s.faults < MAX_FAULTS,
      s' = if (comp(c).cleanups < RETRY_LIMIT)
          spendFault(after(s, withComponent(c, { ...comp(c), cleanups: comp(c).cleanups + 1 }),
            Set(call(c, DisposeHook, Creating, InitializationFailure))))
        else
          spendFault(after(s, withComponent(c, { ...comp(c), stalled: true }), Set())),
    }
  }

  // ready: the start completed and the component is ready.
  action startReturns = {
    nondet c = COMPONENTS.oneOf()
    all {
      comp(c).state == Starting,
      s' = after(s, withComponent(c, { ...comp(c), state: Running, ready: true }), Set()),
    }
  }

  // The component has run for a time without a failure: the graph counts
  // its retries from zero again. The length of that time is not modelled.
  action ranWithoutFailure = {
    nondet c = COMPONENTS.oneOf()
    all {
      comp(c).state == Running,
      comp(c).retries > 0,
      s' = after(s, withComponent(c, { ...comp(c), retries: 0 }), Set()),
    }
  }

  // failure: a hook of a started component fails, its processing fails or one
  // of its tasks fails. The graph records the cause and calls `stop` at once.
  action fails = {
    nondet c = COMPONENTS.oneOf()
    nondet disposition = Set(Retryable, Terminal).oneOf()
    nondet damage = Set(true, false).oneOf()
    all {
      isActive(comp(c).state),
      s.faults < MAX_FAULTS,
      damage implies disposition == Terminal,
      s' = spendFault(after(s,
        withComponent(c, stopping({ ...comp(c), failure: disposition, damaged: damage })),
        Set(call(c, StopHook, comp(c).state, Abort)))),
    }
  }

  // at a boundary: `pause` returned.
  action pauseReturns = {
    nondet c = COMPONENTS.oneOf()
    all {
      comp(c).state == Quiescing,
      s' = after(s, withComponent(c, { ...comp(c), state: Quiesced }), Set()),
    }
  }

  // `stop` returned. The graph decides the next state: Failed if a failure
  // is on record, otherwise Stopped, or Blocked when a dependency is missing.
  action stopReturnsOf(c: int): bool = all {
    comp(c).state == Stopping,
    not(comp(c).stalled),
    s' = after(s,
      withComponent(c, { ...comp(c), state: if (comp(c).failure != NoFailure) Failed else Stopped, ready: false, cleanups: 0 }),
      Set()),
  }

  action stopReturns = {
    nondet c = COMPONENTS.oneOf()
    stopReturnsOf(c)
  }

  // `stop` fails or times out. The component stays in Stopping and the graph
  // tries again, up to the limit. A panic damages the object.
  action stopFails = {
    nondet c = COMPONENTS.oneOf()
    nondet panics = Set(true, false).oneOf()
    all {
      comp(c).state == Stopping,
      not(comp(c).stalled),
      s.faults < MAX_FAULTS,
      s' = {
        val x = if (panics) { ...comp(c), failure: Terminal, damaged: true } else comp(c)
        if (x.cleanups < RETRY_LIMIT)
          spendFault(after(s, withComponent(c, { ...x, cleanups: x.cleanups + 1 }), Set(call(c, StopHook, Stopping, stopMode(x)))))
        else
          spendFault(after(s, withComponent(c, { ...x, stalled: true }), Set()))
      },
    }
  }

  // `dispose` returned: the node is deleted after a removal, and waits in
  // Pending after a replacement or a shutdown.
  action disposeReturnsOf(c: int): bool = all {
    comp(c).state == Disposing,
    comp(c).object,
    not(comp(c).stalled),
    s' = after(s, withComponent(c, disposed(comp(c))), Set()),
  }

  action disposeReturns = {
    nondet c = COMPONENTS.oneOf()
    disposeReturnsOf(c)
  }

  // `dispose` fails or times out. The component stays in Disposing and the
  // graph tries again with the same reason, up to the limit.
  action disposeFails = {
    nondet c = COMPONENTS.oneOf()
    all {
      comp(c).state == Disposing,
      comp(c).object,
      not(comp(c).stalled),
      s.faults < MAX_FAULTS,
      s' = if (comp(c).cleanups < RETRY_LIMIT)
          spendFault(after(s, withComponent(c, { ...comp(c), cleanups: comp(c).cleanups + 1 }),
            Set(call(c, DisposeHook, Disposing, comp(c).reason))))
        else
          spendFault(after(s, withComponent(c, { ...comp(c), stalled: true }), Set())),
    }
  }

  // ------------------------------------------------------------------
  // Requests. A request is valid only in the states given here.
  // ------------------------------------------------------------------

  // added.
  action requestAdd = {
    nondet c = COMPONENTS.oneOf()
    all {
      validAdd(c),
      not(s.shutdown),
      s' = after(s, withComponent(c, { ...NO_COMPONENT, state: Pending, toRun: AUTO_START.contains(c) }), Set()),
    }
  }

  // An addition by a change that is applied as a whole: the node waits for
  // its change.
  action requestAddWithChange = {
    nondet c = COMPONENTS.oneOf()
    all {
      validAdd(c),
      not(s.shutdown),
      s' = after(s,
        withComponent(c, { ...NO_COMPONENT, state: Pending, toRun: AUTO_START.contains(c), awaitsChange: true }), Set()),
    }
  }

  // The change of a node that waits for it is applied: the graph may build
  // the object.
  action requestApplyChange = {
    nondet c = COMPONENTS.oneOf()
    all {
      validApplyChange(c),
      s' = after(s, withComponent(c, { ...comp(c), awaitsChange: false }), Set()),
    }
  }

  // A start request for a stopped component.
  action requestStart = {
    nondet c = COMPONENTS.oneOf()
    all {
      mayRequest,
      validStart(c),
      s' = spendRequest(after(s,
        withComponent(c, { ...comp(c), state: Starting, toRun: true, retries: 0 }),
        Set(call(c, StartHook, Stopped, "")))),
    }
  }

  // A start request for a failed component whose object can be used: start
  // again, on the same object.
  action requestStartAgain = {
    nondet c = COMPONENTS.oneOf()
    all {
      mayRequest,
      validStartAgain(c),
      s' = spendRequest(after(s,
        withComponent(c, { ...comp(c), state: Starting, toRun: true, failure: NoFailure, retries: 0 }),
        Set(call(c, StartHook, Failed, "")))),
    }
  }

  // A start request for a failed component whose object is damaged: the
  // graph replaces the object first.
  action requestStartDamaged = {
    nondet c = COMPONENTS.oneOf()
    all {
      mayRequest,
      validStartDamaged(c),
      s' = spendRequest(after(s, withComponent(c, { ...comp(c), toRun: true, retire: Replacement }), Set())),
    }
  }

  // A stop request for a started component: it finishes its work.
  action requestStop = {
    nondet c = COMPONENTS.oneOf()
    all {
      mayRequest,
      isActive(comp(c).state),
      s' = spendRequest(after(s,
        withComponent(c, stopping({ ...comp(c), toRun: false })),
        Set(call(c, StopHook, comp(c).state, Drain)))),
    }
  }

  // A stop request for a failed component: no hook runs, the failure leaves
  // the record and the graph no longer starts the component by itself.
  action requestStopFailed = {
    nondet c = COMPONENTS.oneOf()
    all {
      mayRequest,
      comp(c).state == Failed,
      not(comp(c).damaged),
      s' = spendRequest(after(s,
        withComponent(c, { ...comp(c), state: Stopped, toRun: false, failure: NoFailure, retries: 0 }),
        Set())),
    }
  }

  // A start request for a component that waits for a producer: no hook runs.
  // The graph records that the component is to run and starts it when it
  // can.
  action requestStartBlocked = {
    nondet c = COMPONENTS.oneOf()
    all {
      mayRequest,
      validStartBlocked(c),
      s' = spendRequest(after(s, withComponent(c, { ...comp(c), toRun: true }), Set())),
    }
  }

  // A stop request for a component that waits for a producer: no hook runs.
  // The graph no longer starts the component by itself.
  action requestStopBlocked = {
    nondet c = COMPONENTS.oneOf()
    all {
      mayRequest,
      comp(c).state == Blocked,
      comp(c).toRun,
      s' = spendRequest(after(s, withComponent(c, { ...comp(c), toRun: false }), Set())),
    }
  }

  // A start request before the object is built: no hook runs. The graph
  // records that the component is to run and starts it when it is built and
  // can start.
  action requestStartUnbuilt = {
    nondet c = COMPONENTS.oneOf()
    all {
      mayRequest,
      validStartUnbuilt(c),
      s' = spendRequest(after(s, withComponent(c, { ...comp(c), toRun: true }), Set())),
    }
  }

  // A stop request before the object is built: no hook runs. The graph
  // builds the component and does not start it by itself.
  action requestStopUnbuilt = {
    nondet c = COMPONENTS.oneOf()
    all {
      mayRequest,
      validStopUnbuilt(c),
      s' = spendRequest(after(s, withComponent(c, { ...comp(c), toRun: false }), Set())),
    }
  }

  // A stop request for a failed component whose object is damaged: the
  // graph replaces the object and does not start the new one. The failure
  // leaves the record with the old object, and the saved state is kept.
  action requestStopDamaged = {
    nondet c = COMPONENTS.oneOf()
    all {
      mayRequest,
      validStopDamaged(c),
      s' = spendRequest(after(s, withComponent(c, { ...comp(c), toRun: false, retire: Replacement }), Set())),
    }
  }

  // For the checks only: the state after the answer to a request for what is
  // already so. The answer may call no hook, and it may change nothing.
  pure def judgedAsSo(before: State, result: State): State =
    { ...result, broken:
        if (result.calls == Set() and result.components == before.components) before.broken
        else before.broken.union(Set("aRequestForWhatIsAlreadySoChangesNothing")) }

  // A start request for a component that starts or runs, or that is to run as
  // soon as it can: it is so already. The answer is success, no hook runs and
  // nothing changes. The model does not count this request and the next one
  // (MAX_REQUESTS). A repeated one leads to the same state again, so the model
  // stays finite, and a check that counts requests still counts those that do
  // something.
  action requestStartStarted = {
    nondet c = COMPONENTS.oneOf()
    all {
      mayRequest,
      validStartStarted(c),
      s' = judgedAsSo(s, after(s, s.components, Set())),
    }
  }

  // A stop request for a component that is at rest or not built yet, and is
  // not to run: it is so already. No hook runs and nothing changes.
  action requestStopNotToRun = {
    nondet c = COMPONENTS.oneOf()
    all {
      mayRequest,
      validStopNotToRun(c),
      s' = judgedAsSo(s, after(s, s.components, Set())),
    }
  }

  // pause, or held: the same pause completed in one step.
  action requestPause = {
    nondet c = COMPONENTS.oneOf()
    nondet held = Set(true, false).oneOf()
    all {
      mayRequest,
      Set(Starting, Running).contains(comp(c).state),
      s' = spendRequest(after(s,
        withComponent(c, { ...comp(c), state: if (held) Quiesced else Quiescing }),
        Set(call(c, Pause, comp(c).state, "")))),
    }
  }

  // withdrawn: the pause is no longer needed.
  action requestWithdraw = {
    nondet c = COMPONENTS.oneOf()
    all {
      mayRequest,
      comp(c).state == Quiescing,
      s' = spendRequest(after(s, withComponent(c, { ...comp(c), state: if (comp(c).ready) Running else Starting }), Set())),
    }
  }

  // resume.
  action requestResume = {
    nondet c = COMPONENTS.oneOf()
    all {
      mayRequest,
      comp(c).state == Quiesced,
      s' = spendRequest(after(s,
        withComponent(c, { ...comp(c), state: if (comp(c).ready) Running else Starting }),
        Set(call(c, Resume, Quiesced, "")))),
    }
  }

  // A restart: an update that needs a stop. The component finishes its work
  // and stops, and the graph starts it again because it is still to run.
  action requestRestart = {
    nondet c = COMPONENTS.oneOf()
    all {
      mayRequest,
      isActive(comp(c).state),
      s' = spendRequest(after(s, withComponent(c, stopping(comp(c))), Set(call(c, StopHook, comp(c).state, Drain)))),
    }
  }

  // A replacement: an update that needs a new object. A started component is
  // stopped first.
  action requestReplace = {
    nondet c = COMPONENTS.oneOf()
    all {
      mayRequest,
      comp(c).retire == NoRetirement,
      WITH_OBJECT.contains(comp(c).state),
      s' = {
        val x = { ...comp(c), retire: Replacement }
        spendRequest(after(s,
          withComponent(c, if (isActive(x.state)) stopping(x) else x),
          if (isActive(x.state)) Set(call(c, StopHook, x.state, Drain)) else Set()))
      },
    }
  }

  // A removal: valid for every component of the graph, in every state.
  action requestRemove = {
    nondet c = COMPONENTS.oneOf()
    all {
      mayRequest,
      comp(c).state != NotInGraph,
      comp(c).retire != Removal,
      s' = {
        val x = { ...comp(c), retire: Removal }
        spendRequest(after(s,
          withComponent(c, if (isActive(x.state)) stopping(x) else x),
          if (isActive(x.state)) Set(call(c, StopHook, x.state, Drain)) else Set()))
      },
    }
  }

  // A retry request for a creation that failed.
  action requestCreateAgain = {
    nondet c = COMPONENTS.oneOf()
    all {
      mayRequest,
      validCreateAgain(c),
      s' = spendRequest(after(s,
        withComponent(c, { ...comp(c), state: Creating, failure: NoFailure, retries: 0 }),
        Set(call(c, Initialize, CreationFailed, "")))),
    }
  }

  // A retry request for a `stop`, a `dispose` or the clean-up of a failed
  // creation whose retries are used up. It is also valid after a shutdown
  // began.
  action requestCleanupAgain = {
    nondet c = COMPONENTS.oneOf()
    all {
      s.requests < MAX_REQUESTS,
      validCleanupAgain(c),
      s' = spendRequest(after(s,
        withComponent(c, { ...comp(c), stalled: false, cleanups: 0 }),
        Set(if (comp(c).state == Stopping) call(c, StopHook, Stopping, stopMode(comp(c)))
            else if (comp(c).state == Creating) call(c, DisposeHook, Creating, InitializationFailure)
            else call(c, DisposeHook, Disposing, comp(c).reason)))),
    }
  }

  // The configuration owner removes the resource. The graph first disposes
  // each component built with it.
  action requestRemoveResource = all {
    mayRequest,
    USES != Set(),
    s.resource == Created,
    not(s.resourceLeaving),
    s' = {
      val users = USES.filter(c => (comp(c).object or comp(c).state == Creating) and comp(c).retire == NoRetirement)
      val m = COMPONENTS.mapBy(c => {
        val x = if (users.contains(c)) { ...comp(c), retire: Replacement } else comp(c)
        if (users.contains(c) and isActive(x.state)) stopping(x) else x
      })
      val calls = users.filter(c => isActive(comp(c).state)).map(c => call(c, StopHook, comp(c).state, Drain))
      { ...spendRequest(after(s, m, calls)), resourceLeaving: true }
    },
  }

  // The configuration owner provides the resource again.
  action requestAddResource = all {
    not(s.shutdown),
    validAddResource,
    s' = { ...after(s, s.components, Set()), resource: Created },
  }

  // A shutdown: every object is stopped if it is started, then disposed. The
  // nodes stay, without objects.
  action requestShutdown = all {
    mayRequest,
    s' = {
      val m = COMPONENTS.mapBy(c => {
        val x = comp(c)
        val y = if ((x.object or x.state == Creating) and x.retire != Removal) { ...x, retire: Shutdown } else x
        if (isActive(y.state)) stopping(y) else y
      })
      val calls = COMPONENTS.filter(c => isActive(comp(c).state)).map(c => call(c, StopHook, comp(c).state, Drain))
      { ...spendRequest(after(s, m, calls)), shutdown: true }
    },
  }

  // Every step, apart from the two requests of a change that is applied as
  // a whole. With this step alone no node waits for its change.
  action stepWithoutWholeChange = any {
    create, createAgain, autoStart, retryStart, beginDispose, eraseCompletes, releaseResource,
    creationReturns, creationCleanupReturns, creationCleanupFails,
    startReturns, ranWithoutFailure, fails, pauseReturns, stopReturns, stopFails, disposeReturns, disposeFails,
    requestAdd,
    requestStart, requestStartAgain, requestStartDamaged, requestStartBlocked, requestStop, requestStopFailed, requestStopBlocked,
    requestStartUnbuilt, requestStopUnbuilt, requestStopDamaged,
    requestStartStarted, requestStopNotToRun,
    requestPause, requestWithdraw, requestResume, requestRestart, requestReplace, requestRemove,
    requestCreateAgain, requestCleanupAgain, requestRemoveResource, requestAddResource, requestShutdown,
  }

  action step = any { stepWithoutWholeChange, requestAddWithChange, requestApplyChange }

  // ------------------------------------------------------------------
  // The graph's change status
  // ------------------------------------------------------------------

  // A hook of the component is running, or the graph is about to finish its
  // erasure.
  def inProgress(c: int): bool = or {
    Set(Starting, Quiescing).contains(comp(c).state),
    Set(Creating, Stopping, Disposing).contains(comp(c).state) and not(comp(c).stalled),
  }

  // The graph will take a step for the component by itself.
  def graphWillAct(c: int): bool =
    canCreate(c) or canCreateAgain(c) or canAutoStart(c) or canRetryStart(c) or canBeginDispose(c)

  // Something is in progress, a paused component waits for the end of a
  // change, or the graph has a step to take.
  val changing: bool = or {
    COMPONENTS.exists(c => inProgress(c) or comp(c).state == Quiesced or graphWillAct(c)),
    canReleaseResource,
  }

  // The component is in a state that only a person or a change from outside
  // can end: it has a failure on record, its clean-up retries are used up,
  // it cannot be built, it waits for a producer that is not in the graph or
  // whose removal waits for its clean-up, or a connection from a producer in
  // the graph does not fit. This is stated from the states alone, apart from
  // the causes below.
  def needsAttention(c: int): bool = or {
    comp(c).failure != NoFailure,
    comp(c).stalled,
    comp(c).state == Pending and not(comp(c).awaitsChange) and not(s.shutdown),
    comp(c).state == Blocked and producersOf(c).exists(p => comp(p).state == NotInGraph),
    comp(c).state == Blocked and producersOf(c).exists(p => isLeaving(comp(p)) and comp(p).stalled),
    comp(c).state == Blocked and producersOf(c).exists(p => MISFITS.contains((p, c)) and comp(p).state != NotInGraph),
  }

  // The graph's change status: whether the graph still has a step of its
  // own to take. It does not say whether the graph works.
  val graphStatus: GraphStatus = if (changing) Changing else Settled

  // ------------------------------------------------------------------
  // What needs fixing
  // ------------------------------------------------------------------

  // What keeps a component from running, at the component itself. The
  // graph does not change it by itself: a request does, or a change of the
  // definition.
  type Problem = str
  // It is named as a producer and is not in the graph: add it.
  pure val NotAdded: Problem = "not in the graph"
  // It cannot be built: provide the resource. While the graph is still
  // releasing the resource, the problem is at the component that holds it.
  pure val NoResource: Problem = "resource absent"
  // Its creation failed and the graph does not try again: request it.
  pure val CreationHasFailed: Problem = "creation failed"
  // It failed: request a start, which starts the same object again.
  pure val HasFailed: Problem = "failed"
  // It failed and its object is damaged: request a start, which replaces
  // the object first, or a stop, which replaces it and leaves the component
  // Stopped.
  pure val ObjectDamaged: Problem = "failed, object damaged"
  // Its `stop`, its `dispose` or the clean-up of its failed creation failed
  // as often as the limit allows: request the clean-up again.
  pure val CleanUpHasFailed: Problem = "clean-up failed"
  // A connection from a producer in the graph does not fit: change the
  // definition of one of the two.
  pure val DoesNotFit: Problem = "a connection does not fit"
  // It is not to run: nobody asked for a start, or a stop was requested.
  pure val NotToRun: Problem = "not to run"
  // Its node waits for its change: the change is applied, or the node is
  // removed.
  pure val WaitsForItsChange: Problem = "waits for its change"

  // The problems that need a person or a change from outside. A component
  // that is not to run is explained, and nothing needs fixing. So is a node
  // that waits for its change.
  pure val TO_FIX: Set[Problem] =
    Set(NotAdded, NoResource, CreationHasFailed, HasFailed, ObjectDamaged, CleanUpHasFailed, DoesNotFit)

  def problemsAt(c: int): Set[Problem] = {
    val x = comp(c)
    Set(
      if (x.state == NotInGraph) NotAdded else "",
      if (x.stalled) CleanUpHasFailed else "",
      if (x.state == Failed and x.damaged) ObjectDamaged else "",
      if (x.state == Failed and not(x.damaged)) HasFailed else "",
      if (x.state == CreationFailed) CreationHasFailed else "",
      if (Set(Pending, CreationFailed).contains(x.state) and not(x.awaitsChange)
        and USES.contains(c) and s.resource == Released) NoResource else "",
      if (x.state == Blocked and producersOf(c).exists(p => MISFITS.contains((p, c)) and comp(p).state != NotInGraph))
        DoesNotFit else "",
      if (Set(Stopped, Blocked).contains(x.state) and not(x.toRun)) NotToRun else "",
      if (x.state == Pending and x.awaitsChange) WaitsForItsChange else "",
    ).exclude(Set(""))
  }

  // (c, p): the component `c` is in the graph and is not started, and it
  // takes input from `p`, which is not present: `p` is not in the graph, is
  // leaving it, or its node waits for its change. A node that waits for its
  // change waits for nothing else.
  def waitsFor: Set[(int, int)] =
    INPUTS.filter(e => and {
      comp(e._2).state != NotInGraph,
      not(comp(e._2).awaitsChange),
      not(isActive(comp(e._2).state)),
      not(isPresent(comp(e._1))),
    }).map(e => (e._2, e._1))

  // The components that still hold the resource while the graph releases
  // it: each has an object that was built with it, or is being built.
  def holders: Set[int] =
    if (s.resourceLeaving) USES.filter(u => comp(u).object or comp(u).state == Creating) else Set()

  // (c, u): the component `c` cannot be built, because the graph is
  // releasing the resource that it uses and `u` still holds that resource.
  def waitsForRelease: Set[(int, int)] =
    tuples(USES.filter(c => Set(Pending, CreationFailed).contains(comp(c).state) and not(comp(c).awaitsChange)), holders)

  // A cause: a problem, and the component that has it.
  type Cause = { root: int, problem: Problem }

  // Every problem at the components of `roots`.
  def problemsAmong(roots: Set[int]): Set[Cause] =
    roots.map(r => problemsAt(r).map(p => { root: r, problem: p })).flatten()

  // The problems of a producer for which it is not present: it is not in the
  // graph, its removal waits for a clean-up that failed, or its node waits for
  // its change. Any other problem of a producer that leaves the graph goes
  // with it, and is no cause for a component after it.
  pure val WHY_NOT_PRESENT: Set[Problem] = Set(NotAdded, CleanUpHasFailed, WaitsForItsChange)

  // Why a component does not run: each problem at the component itself, why
  // each producer of it that is not present is not, and each problem at a
  // component that holds the resource which it waits for. What a holder waits
  // for itself is not a cause: its object holds the resource, whatever its
  // producers do.
  def causesOf(c: int): Set[Cause] =
    problemsAmong(Set(c).union(waitsForRelease.filter(w => w._1 == c).map(w => w._2)))
      .union(problemsAmong(waitsFor.filter(w => w._1 == c).map(w => w._2)).filter(k => WHY_NOT_PRESENT.contains(k.problem)))

  // What needs fixing in the graph: the causes, for the components of the
  // graph, that need a person or a change from outside.
  def needsFixing: Set[Cause] =
    COMPONENTS.filter(c => comp(c).state != NotInGraph).map(c => causesOf(c)).flatten()
      .filter(k => TO_FIX.contains(k.problem))

  // The components of the graph that a cause holds back: the component
  // that has the problem, and every component that does not run because of
  // it.
  def heldBack(k: Cause): Set[int] =
    COMPONENTS.filter(c => comp(c).state != NotInGraph and causesOf(c).contains(k))

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  // [P2] A component moves only along the documented transitions.
  val documentedTransitions = COMPONENTS.forall(c =>
    s.before.get(c) == comp(c).state or TRANSITIONS.contains((s.before.get(c), comp(c).state)))

  // [P2, P3] The component was at rest without a failure, and one step made
  // it Failed.
  def failedAtRest(c: int): bool =
    Set(Stopped, Blocked).contains(s.before.get(c)) and comp(c).state == Failed

  // [P2, P3] Only a change of a host makes a component at rest Failed. The
  // table has that change of state, and no step of this model makes it: here
  // a component is Failed only from Stopping.
  val onlyAChangeOfAHostFailsAtRest = COMPONENTS.forall(c => not(failedAtRest(c)))

  // [P2] The graph calls a hook only in a state where that hook is valid.
  val hooksOnlyWhereValid = s.calls.forall(k => VALID_CALLS.contains((k.hook, k.from)))

  // [P2] A dispose with `DisposeReason::InitializationFailure` is the clean-up of
  // a failed creation, and nothing else is.
  val initializationFailureOnlyFromCreating = s.calls.forall(k =>
    k.hook == DisposeHook implies (k.from == Creating iff k.arg == InitializationFailure))

  // [P1] The state says whether an initialized object exists.
  val stateMatchesObject = COMPONENTS.forall(c => and {
    WITH_OBJECT.contains(comp(c).state) implies comp(c).object,
    WITHOUT_OBJECT.contains(comp(c).state) implies not(comp(c).object),
  })

  // [P1, P4] Stopped means that the component can start: its object can be used, no
  // failure is on record, every producer it takes input from is present and
  // every connection from them fits.
  val stoppedCanStart = COMPONENTS.forall(c => comp(c).state == Stopped implies and {
    canStart(s.components, c),
    comp(c).failure == NoFailure,
    not(comp(c).damaged),
  })

  // [P1, P5, P7] Blocked means that the component did not fail and waits for a producer
  // that is not present (not in the graph, or leaving it), or for a
  // connection that does not fit.
  val blockedWaitsForInput = COMPONENTS.forall(c => comp(c).state == Blocked implies and {
    not(canStart(s.components, c)),
    comp(c).failure == NoFailure,
    not(comp(c).damaged),
  })

  // [P4, P5, P7] A started component is to run, has no failure on record and has every
  // input: each producer is present, and every connection from a producer
  // fits.
  val activeHasItsInputs = COMPONENTS.forall(c => isActive(comp(c).state) implies and {
    comp(c).toRun,
    comp(c).failure == NoFailure,
    producersOf(c).forall(p => isPresent(comp(p)) and not(MISFITS.contains((p, c)))),
  })

  // [P5] A producer that leaves the graph blocks each component that takes input
  // from it: from the moment its removal begins, and for as long as the
  // removal waits for a clean-up that failed. Such a component is not
  // started, and it is not Stopped, which means that it can start.
  val aProducerThatLeavesBlocksItsSubscribers = INPUTS.forall(e =>
    (comp(e._1).state == NotInGraph or comp(e._1).retire == Removal) implies
      not(ACTIVE.union(Set(Stopped)).contains(comp(e._2).state)))

  // A start request or a stop request is valid for the component. The three
  // other stop requests are for a started, a Failed and a Blocked component.
  def startOrStopIsValid(c: int): bool = or {
    validStart(c), validStartAgain(c), validStartDamaged(c), validStartBlocked(c), validStartUnbuilt(c),
    validStopUnbuilt(c), validStopDamaged(c),
    validStartStarted(c), validStopNotToRun(c),
  }

  // [P9] A request is valid only in the states that are documented for it. After
  // a failed creation no start request and no stop request is valid: the
  // request is "create again".
  val noStartOrStopAfterFailedCreation = COMPONENTS.forall(c =>
    comp(c).state == CreationFailed implies not(startOrStopIsValid(c)))

  // [P9] A start that comes while a stop is under way asks for something that is
  // not so: the component drains and stops. No start request and no stop
  // request is valid before that `stop` has returned, and none is while the
  // component is disposed.
  val noStartOrStopWhileItStops = COMPONENTS.forall(c =>
    Set(Stopping, Disposing).contains(comp(c).state) implies not(startOrStopIsValid(c)))

  // [P9] A request for what is already so is valid: a start for a component that
  // starts or runs, or that is at rest or not built yet and is to run already,
  // and a stop for a component that is at rest or not built yet and is not to
  // run. It calls no hook and changes nothing. A start for a component that is
  // leaving the graph is not such a request: it will not run.
  val aRequestForWhatIsAlreadySoChangesNothing =
    not(s.broken.contains("aRequestForWhatIsAlreadySoChangesNothing")) and COMPONENTS.forall(c => and {
      Set(Starting, Running).contains(comp(c).state) implies validStartStarted(c),
      (Set(Pending, Creating, Blocked, Stopped).contains(comp(c).state) and comp(c).toRun and comp(c).retire != Removal)
        implies validStartStarted(c),
      comp(c).retire == Removal implies not(validStartStarted(c)),
      (Set(Pending, Creating, Blocked, Stopped).contains(comp(c).state) and not(comp(c).toRun)) implies validStopNotToRun(c),
    })

  // [P3] A failure is on record exactly in the failed states, and while the
  // stop, the dispose or the clean-up of a creation that follows it is in
  // progress.
  val failureIsShown = COMPONENTS.forall(c => and {
    Set(Failed, CreationFailed).contains(comp(c).state) implies comp(c).failure != NoFailure,
    comp(c).failure != NoFailure implies
      (Set(Failed, CreationFailed, Stopping, Disposing).contains(comp(c).state) or cleansUpCreation(comp(c))),
    cleansUpCreation(comp(c)) implies comp(c).failure != NoFailure,
  })

  // [P3] A damaged object is never started again: it is stopped, then it waits in
  // Failed for its dispose.
  val damagedObjectNeverStarted = COMPONENTS.forall(c =>
    comp(c).damaged implies Set(Stopping, Failed, Disposing).contains(comp(c).state))

  // [P3] A component whose dispose is wanted is not started.
  val retiringNeverActive = COMPONENTS.forall(c =>
    isActive(comp(c).state) implies comp(c).retire == NoRetirement)

  // [P8] The graph's own retries stay within the limit, and a clean-up waits for a
  // request only when its retries are used up.
  val retriesWithinLimit = COMPONENTS.forall(c => and {
    comp(c).retries <= RETRY_LIMIT,
    comp(c).cleanups <= RETRY_LIMIT,
    comp(c).stalled implies and {
      Set(Stopping, Disposing).contains(comp(c).state) or cleansUpCreation(comp(c)),
      comp(c).cleanups == RETRY_LIMIT,
    },
  })

  // [P10] A component's saved state is kept through every stop, failure,
  // replacement and shutdown: only the removal of its node erases it.
  val savedStateKeptUntilRemoval = COMPONENTS.forall(c => comp(c).built implies comp(c).saved)

  // [P6] The resource outlives every object built with it.
  val resourceOutlivesObjects = s.resource == Released implies
    USES.forall(c => not(comp(c).object) and comp(c).state != Creating)

  // [P14] After a shutdown, once nothing is in progress, no object is left, apart
  // from one whose clean-up waits for a retry request.
  val shutdownLeavesNoObject = (s.shutdown and not(changing)) implies
    COMPONENTS.forall(c => not(comp(c).object) or comp(c).stalled)

  def wanted(c: int): bool = comp(c).state != NotInGraph and comp(c).toRun and not(comp(c).awaitsChange)
  // [P4, P12, P13] Progress. When the graph is Settled and nothing needs fixing, every
  // component that is to run is Running, unless it, or a producer it takes
  // input from, waits for its change. Whether a producer is to run, and
  // whether it runs, makes no difference.
  val nothingToFixRunsWhatItCan = (graphStatus == Settled and needsFixing == Set() and not(s.shutdown)) implies
    COMPONENTS.forall(c =>
      (wanted(c) and producersOf(c).forall(p => not(comp(p).awaitsChange)))
      implies comp(c).state == Running)


  // [P13] What needs fixing. When nothing is in progress, every component of the
  // graph that does not run has a cause: no component waits without a
  // reason that the graph can state.
  val everyWaitIsExplained = (not(changing) and not(s.shutdown)) implies
    COMPONENTS.forall(c =>
      (comp(c).state != NotInGraph and comp(c).state != Running) implies causesOf(c) != Set())

  // [P4, P13] A cause is at the component itself, at a producer of it that is not
  // present, or at a component that holds the resource which the component
  // waits for. A producer that is not in the graph is a cause for that, and
  // so is one whose node waits for its change. A producer that is leaving the
  // graph is a cause only for a clean-up that failed. Any other producer in
  // the graph is never a cause, whatever its state: not a producer that has
  // failed, has stopped or is not built.
  // A component that takes input from it is never a cause through that
  // connection: it is one only while it holds the resource that the
  // component waits for.
  val causeIsOwnOrAbsentProducerOrHeldResource = COMPONENTS.forall(c =>
    causesOf(c).forall(k => and {
      or {
        k.root == c,
        INPUTS.contains((k.root, c)) and or {
          comp(k.root).state == NotInGraph and k.problem == NotAdded,
          comp(k.root).awaitsChange and k.problem == WaitsForItsChange,
          comp(k.root).retire == Removal and k.problem == CleanUpHasFailed,
        },
        waitsForRelease.contains((c, k.root)),
      },
      problemsAt(k.root).contains(k.problem),
    }))

  // [P5, P13] While the removal of a producer waits for a clean-up that failed,
  // that clean-up is a cause for each component in the graph that takes input
  // from the producer. The list of what needs fixing has it and names the
  // component as held back, and the request that fixes it is valid: clean up
  // again. (A node that waits for its change waits for nothing else.)
  val aRemovalThatWaitsIsACauseForItsSubscribers = INPUTS.forall(e => {
    val cleanUp = { root: e._1, problem: CleanUpHasFailed }
    and {
      comp(e._1).retire == Removal, comp(e._1).stalled,
      comp(e._2).state != NotInGraph, not(comp(e._2).awaitsChange),
    } implies and {
      causesOf(e._2).contains(cleanUp), needsFixing.contains(cleanUp), heldBack(cleanUp).contains(e._2),
      validCleanupAgain(e._1),
    }
  })

  // [P6, P13] A component that waits for the resource to be released does not wait
  // without end: while nothing is in progress, a component that holds the
  // resource has a problem that a request fixes, and that request is valid.
  val heldResourceHasAFix = (not(changing) and not(s.shutdown)) implies
    waitsForRelease.forall(w => validCleanupAgain(w._2))

  // [P13] The list of what needs fixing is empty exactly when no component is in
  // a state that only a person or a change from outside can end. The two
  // sides are stated apart: one from the causes, one from the states.
  val needsFixingMatchesTheStates = (not(changing) and not(s.shutdown)) implies
    (COMPONENTS.exists(c => needsAttention(c)) == (needsFixing != Set()))

  // [P13] A component that is started has no cause, so no entry of the list holds
  // it back. A problem in one part of the graph says nothing about a part
  // that runs.
  val startedHasNoCause = COMPONENTS.forall(c => isActive(comp(c).state) implies and {
    causesOf(c) == Set(),
    needsFixing.forall(k => not(heldBack(k).contains(c))),
  })

  // [P13] Every entry of the list holds back at least one component of the graph,
  // and the component that has the problem is among them when it is in the
  // graph.
  val entryHoldsBackWhatWaits = needsFixing.forall(k => and {
    heldBack(k) != Set(),
    comp(k.root).state != NotInGraph implies heldBack(k).contains(k.root),
  })

  // [P9, P13] The request that fixes a problem is valid in the state of the component
  // that has the problem. A creation is requested again once the resource
  // is there, and a failed component is started again once its producers
  // are present.
  val fixIsAValidRequest = (not(changing) and not(s.shutdown)) implies
    COMPONENTS.forall(c => {
      val p = problemsAt(c)
      and {
        p.contains(NotAdded) implies validAdd(c),
        p.contains(NoResource) implies validAddResource,
        (p.contains(CreationHasFailed) and not(p.contains(NoResource))) implies validCreateAgain(c),
        (p.contains(HasFailed) and canStart(s.components, c)) implies validStartAgain(c),
        p.contains(ObjectDamaged) implies (validStartDamaged(c) and validStopDamaged(c)),
        p.contains(CleanUpHasFailed) implies validCleanupAgain(c),
        p.contains(NotToRun) implies (validStart(c) or validStartBlocked(c)),
        p.contains(WaitsForItsChange) implies validApplyChange(c),
      }
    })

  // [P11] Only a node whose object is not built waits for its change: the graph
  // takes no step for it by itself.
  val onlyAPendingNodeWaitsForItsChange = COMPONENTS.forall(c => comp(c).awaitsChange implies and {
    comp(c).state == Pending or (comp(c).state == Disposing and not(comp(c).object)),
    not(canCreate(c)),
  })

  // [P3, P4] One step changes one component. A step changes the state of at
  // most one component, apart from the record of whether a component that
  // is not started can start (Stopped or Blocked). The exceptions are the
  // step in which the removal of a component begins, which also stops each
  // started component that takes input from it and changes no other (P5), the
  // removal of the resource (P6) and a shutdown (P14). So what one component
  // does, its failure included, changes the state of no other component.
  val oneStepChangesOneComponent = {
    val changed = COMPONENTS.filter(c =>
      comp(c).state != s.before.get(c) and Set(comp(c).state, s.before.get(c)) != Set(Stopped, Blocked))
    or {
      changed.size() <= 1,
      COMPONENTS.exists(p => comp(p).retire == Removal and changed.exclude(Set(p)).forall(c =>
        producersOf(c).contains(p) and isActive(s.before.get(c)) and comp(c).state == Stopping)),
      s.resourceLeaving and changed.subseteq(USES),
      s.shutdown,
    }
  }

  // [P2] The graph calls a hook in the state that the component is in. The
  // state that a call names is the state of the component before the step.
  // So `hooksOnlyWhereValid` speaks of the state that the component was in:
  // `resume` is not called while `pause` has not returned.
  val callNamesTheStateBefore = s.calls.forall(k => k.from == s.before.get(k.component))

  // [P2, P3] A component goes to Stopping only in a step that calls its
  // `stop`. So a failure of a started component calls `stop` at once.
  val stoppingCallsStop = COMPONENTS.forall(c =>
    (comp(c).state == Stopping and s.before.get(c) != Stopping) implies
      s.calls.exists(k => k.component == c and k.hook == StopHook))

  // [P3, P5] A stop after a failure is an abort. Every other stop is a drain:
  // the component finishes its work. So a component whose producer is
  // removed finishes its work.
  val onlyAFailureAborts = s.calls.forall(k => k.hook == StopHook implies
    k.arg == (if (comp(k.component).failure != NoFailure) Abort else Drain))

  // [P8] The graph counts its own retries of a failed start and of a failed
  // creation. While no request was made, only the graph starts a Failed
  // component or creates again, so the count is then more than zero.
  val graphCountsItsRetries = s.requests == 0 implies s.calls.forall(k =>
    Set((StartHook, Failed), (Initialize, CreationFailed)).contains((k.hook, k.from))
      implies comp(k.component).retries > 0)

  // [P8] The clean-up of a failed creation comes first. When the graph calls
  // `dispose` for a half-built object, the component is still in Creating,
  // and it is CreationFailed only after that `dispose` has returned.
  val creationFailedAfterItsCleanup = s.calls.forall(k =>
    k.arg == InitializationFailure implies cleansUpCreation(comp(k.component)))

  // [P10] The removal of a component erases its saved state: nothing is kept
  // for a component that is not in the graph.
  val removalErasesSavedState = COMPONENTS.forall(c =>
    comp(c).state == NotInGraph implies not(comp(c).saved))

  // ------------------------------------------------------------------
  // Things finish
  // ------------------------------------------------------------------

  // Each check here is about a whole run, and not about one state. It holds
  // for every run in which no step that the graph or a component can take
  // by itself stays untaken for ever: a step of the graph, and the return of
  // a hook. A request and a failure are not such steps, so a run in which
  // no more requests come still counts.
  action ownStep = any {
    // The steps of the graph.
    retryStart, autoStart, createAgain, create,
    releaseResource, eraseCompletes, beginDispose,
    // The return of a hook, and a component that runs on without a failure.
    disposeReturns, stopReturns, pauseReturns,
    ranWithoutFailure, startReturns, creationCleanupReturns, creationReturns,
  }

  // A component is paused. Only a request ends that.
  def paused: bool = COMPONENTS.exists(c => comp(c).state == Quiesced)

  // [P12] The graph settles. Whatever was asked for, the graph comes to a
  // state in which it has no step of its own to take, or in which a
  // component is paused and waits for a request.
  temporal theGraphSettles = weakFair(ownStep, s) implies always(eventually(not(changing) or paused))

  // Witness: the same without the steps that the graph and the components
  // take by themselves.
  temporal theGraphSettlesWithNoStepTaken = always(eventually(not(changing) or paused))

  // [P3, P8] Every stop returns. A component leaves Stopping, unless its
  // `stop` failed more often than the graph tries it again.
  temporal everyStopReturns = weakFair(ownStep, s) implies
    COMPONENTS.forall(c => always(comp(c).state == Stopping implies
      eventually(comp(c).state != Stopping or comp(c).stalled)))

  // [P9, P8] Every removal ends. A removed component leaves the graph,
  // unless a clean-up failed more often than the graph tries it again.
  temporal everyRemovalEnds = weakFair(ownStep, s) implies
    COMPONENTS.forall(c => always(comp(c).retire == Removal implies
      eventually(comp(c).state == NotInGraph or comp(c).stalled)))

  // [P14, P8] Every shutdown ends. After a shutdown each component comes to
  // have no object and nothing in progress, unless a clean-up failed more
  // often than the graph tries it again.
  temporal everyShutdownEnds = weakFair(ownStep, s) implies
    always(s.shutdown implies eventually(COMPONENTS.forall(c =>
      (not(comp(c).object) and not(inProgress(c))) or comp(c).stalled)))

  // ------------------------------------------------------------------
  // [P8] A start request starts the retry count again. The graph used up its
  // retries before any request was made, and the component is Failed. When
  // the first request starts it again, the count is zero.
  temporal startRequestCountsFromZero = COMPONENTS.forall(c => always(
    (comp(c).state == Failed and comp(c).retries == RETRY_LIMIT
      and s.requests == 0 and s.faults == RETRY_LIMIT + 1) implies
    always((comp(c).state == Starting and s.requests == 1 and s.faults == RETRY_LIMIT + 1)
      implies comp(c).retries == 0)))

  // Witnesses: the model makes each documented transition, apart from the two
  // from rest to Failed. `unit_change.qnt` has the witnesses of those.
  // ------------------------------------------------------------------

  def moved(a: ComponentState, b: ComponentState): bool =
    COMPONENTS.exists(c => s.before.get(c) == a and comp(c).state == b)

  val witnessNoAdded = not(moved(NotInGraph, Pending))
  val witnessNoCreate = not(moved(Pending, Creating))
  val witnessNoRemovalBeforeBuilt = not(moved(Pending, Disposing))
  val witnessNoBuiltCanStart = not(moved(Creating, Stopped))
  val witnessNoBuiltBlocked = not(moved(Creating, Blocked))
  val witnessNoCreationFails = not(moved(Creating, CreationFailed))
  val witnessNoCreateAgain = not(moved(CreationFailed, Creating))
  val witnessNoRemovalAfterFailedCreation = not(moved(CreationFailed, Disposing))
  val witnessNoDependencyMet = not(moved(Blocked, Stopped))
  val witnessNoDisposeOfBlocked = not(moved(Blocked, Disposing))
  val witnessNoDependencyLost = not(moved(Stopped, Blocked))
  val witnessNoStart = not(moved(Stopped, Starting))
  val witnessNoDisposeOfStopped = not(moved(Stopped, Disposing))
  val witnessNoReady = not(moved(Starting, Running))
  val witnessNoPauseWhileStarting = not(moved(Starting, Quiescing))
  val witnessNoHeldWhileStarting = not(moved(Starting, Quiesced))
  val witnessNoStopWhileStarting = not(moved(Starting, Stopping))
  val witnessNoPause = not(moved(Running, Quiescing))
  val witnessNoHeld = not(moved(Running, Quiesced))
  val witnessNoStop = not(moved(Running, Stopping))
  val witnessNoBoundary = not(moved(Quiescing, Quiesced))
  val witnessNoWithdrawn = not(moved(Quiescing, Running))
  val witnessNoWithdrawnBeforeReady = not(moved(Quiescing, Starting))
  val witnessNoStopWhileQuiescing = not(moved(Quiescing, Stopping))
  val witnessNoResume = not(moved(Quiesced, Running))
  val witnessNoResumeBeforeReady = not(moved(Quiesced, Starting))
  val witnessNoStopWhileQuiesced = not(moved(Quiesced, Stopping))
  val witnessNoStopped = not(moved(Stopping, Stopped))
  val witnessNoStoppedThenBlocked = not(moved(Stopping, Blocked))
  val witnessNoFailed = not(moved(Stopping, Failed))
  val witnessNoStartAgain = not(moved(Failed, Starting))
  val witnessNoStopRequestOnFailed = not(moved(Failed, Stopped))
  val witnessNoStopRequestOnFailedThenBlocked = not(moved(Failed, Blocked))
  val witnessNoDisposeOfFailed = not(moved(Failed, Disposing))
  val witnessNoRemoved = not(moved(Disposing, NotInGraph))
  val witnessNoReplacedOrShutDown = not(moved(Disposing, Pending))

  // Witnesses: the situations the properties speak of.
  val witnessNoStalledStop = not(COMPONENTS.exists(c => comp(c).state == Stopping and comp(c).stalled))
  val witnessNoStalledDispose = not(COMPONENTS.exists(c => comp(c).state == Disposing and comp(c).stalled))
  val witnessNoRetryOfStartByGraph =
    not(s.calls.exists(k => k.hook == StartHook and k.from == Failed and comp(k.component).retries > 0))
  val witnessNoRetryOfCreationByGraph =
    not(s.calls.exists(k => k.hook == Initialize and k.from == CreationFailed and comp(k.component).retries > 0))
  val witnessNoRetriesUsedUp =
    not(COMPONENTS.exists(c => comp(c).state == Failed and comp(c).failure == Retryable
      and comp(c).toRun and not(changing)))
  val witnessNoDamagedObject = not(COMPONENTS.exists(c => comp(c).state == Failed and comp(c).damaged))
  val witnessNoDamagedObjectReplaced =
    not(s.calls.exists(k => k.hook == DisposeHook and k.arg == Replacement and comp(k.component).damaged))
  val witnessNoCleanupOfFailedInitialization =
    not(s.calls.exists(k => k.hook == DisposeHook and k.arg == InitializationFailure))
  // The clean-up of a failed creation used up its retries and waits for a
  // retry request.
  val witnessNoStalledCleanupOfFailedCreation =
    not(COMPONENTS.exists(c => cleansUpCreation(comp(c)) and comp(c).stalled))
  // A component is Running before its producer was ever built.
  val witnessNoRunningBeforeItsProducer =
    not(INPUTS.exists(e => comp(e._2).state == Running
      and Set(Pending, Creating, CreationFailed).contains(comp(e._1).state) and not(comp(e._1).built)))
  // A component is Running behind a producer that was stopped by request:
  // the graph is Settled and nothing needs fixing.
  val witnessNoRunningBehindStoppedProducer =
    not(graphStatus == Settled and needsFixing == Set() and not(s.shutdown)
      and INPUTS.exists(e => comp(e._2).state == Running and comp(e._1).state == Stopped and not(comp(e._1).toRun)))
  // A component is Running behind a producer that has failed.
  val witnessNoRunningBehindFailedProducer =
    not(INPUTS.exists(e => comp(e._2).state == Running and comp(e._1).state == Failed))
  // A start request, and a stop request, recorded before the object was
  // built. An addition sets the wish from AUTO_START, and no other request
  // is valid for a node that never had an object.
  val witnessNoStartRecordedBeforeBuilt =
    not(COMPONENTS.exists(c => Set(Pending, Creating).contains(comp(c).state) and not(comp(c).built)
      and comp(c).toRun and not(AUTO_START.contains(c))))
  val witnessNoStopRecordedBeforeBuilt =
    not(COMPONENTS.exists(c => Set(Pending, Creating).contains(comp(c).state) and not(comp(c).built)
      and not(comp(c).toRun) and AUTO_START.contains(c)))
  // A stop request replaced a damaged object. With one request, only that
  // request both clears the wish to run and asks for the replacement.
  val witnessNoStopReplacesDamagedObject =
    not(COMPONENTS.exists(c => s.requests == 1 and AUTO_START.contains(c) and not(USES.contains(c))
      and comp(c).state == Disposing and comp(c).reason == Replacement and comp(c).damaged and not(comp(c).toRun)))
  val witnessNoAbort = not(s.calls.exists(k => k.hook == StopHook and k.arg == Abort))
  // The graph starts a Failed component again before any request was made.
  val witnessNoRetryOfStartBeforeAnyRequest =
    not(s.requests == 0 and s.calls.exists(k => k.hook == StartHook and k.from == Failed))
  // Witness for P9: a stop request for a started component records that the
  // component is not to run. A started component is to run, so only that request leads to
  // Stopping with the wish cleared.
  val witnessNoStopRecordedWhileStarted =
    not(COMPONENTS.exists(c => comp(c).state == Stopping and not(comp(c).toRun)))
  // The graph stops a started component because the removal of a producer of
  // it began in this step. (Behind a producer that was leaving before, no
  // component is started.)
  val witnessNoStopOfDependent =
    not(s.calls.exists(k => k.hook == StopHook and k.arg == Drain and k.from != Stopping
      and producersOf(k.component).exists(p => comp(p).retire == Removal)))
  // The `stop` of a producer that is removed failed as often as the limit
  // allows, so the removal waits for a request, and the graph is Settled. The
  // component after it is to run and is Blocked, and the list names the
  // clean-up of the producer, which holds back the two and no other.
  val witnessNoBlockedBehindARemovalThatWaits =
    not(graphStatus == Settled and INPUTS.exists(e => and {
      comp(e._1).retire == Removal, comp(e._1).state == Stopping, comp(e._1).stalled,
      comp(e._2).state == Blocked, comp(e._2).toRun,
      heldBack({ root: e._1, problem: CleanUpHasFailed }) == Set(e._1, e._2),
    }))
  // Witnesses for P9: a request for what is already so. No request that
  // counts was made, nothing has failed, and the last step called no hook and
  // changed the state of no component. When no node is Pending, only a request
  // for what is already so is such a step: a start if no stop is valid as one,
  // and a stop if no start is.
  def nothingHappened: bool = and {
    s.requests == 0, s.faults == 0, s.calls == Set(),
    COMPONENTS.forall(c => s.before.get(c) == comp(c).state and comp(c).state != Pending),
  }
  def onlyAStart: bool = nothingHappened and COMPONENTS.forall(c => not(validStopNotToRun(c)))
  def onlyAStop: bool = nothingHappened and COMPONENTS.forall(c => not(validStartStarted(c)))
  val witnessNoStartOfARunningComponent = not(onlyAStart and COMPONENTS.exists(c => comp(c).state == Running))
  val witnessNoStartOfAStartingComponent = not(onlyAStart and COMPONENTS.exists(c => comp(c).state == Starting))
  // The same for a component that is to run already, and is Blocked or not
  // built yet. (No other component is in the graph.)
  def onlyOneIn(state: ComponentState): bool =
    COMPONENTS.exists(c => comp(c).state == state) and COMPONENTS.forall(c => Set(state, NotInGraph).contains(comp(c).state))
  val witnessNoStartOfABlockedComponent = not(onlyAStart and onlyOneIn(Blocked))
  val witnessNoStartOfAComponentThatIsNotBuilt = not(onlyAStart and onlyOneIn(Creating))
  // A stop request for a component that is Stopped and is not to run. (No
  // other component is in the graph. One request that counts may have come
  // before: it recorded that the component is not to run. No request that
  // counts leaves a component Stopped.)
  val witnessNoStopOfAStoppedComponent = not(and {
    s.requests <= 1, s.faults == 0, s.calls == Set(), onlyOneIn(Stopped),
    COMPONENTS.forall(c => s.before.get(c) == comp(c).state and (comp(c).state == Stopped implies not(comp(c).toRun))),
  })
  val witnessNoStopOfABlockedComponent =
    not(onlyAStop and COMPONENTS.exists(c => comp(c).state == Blocked and not(comp(c).toRun)))
  val witnessNoStopOfAComponentThatIsNotBuilt =
    not(onlyAStop and COMPONENTS.exists(c => comp(c).state == Creating and not(comp(c).toRun)))
  val witnessNoRunningProducerOfFailedSubscriber =
    not(INPUTS.exists(e => comp(e._1).state == Running and comp(e._2).state == Failed))
  val witnessNoBlockedBehindRemovedProducer =
    not(INPUTS.exists(e => s.before.get(e._1) == Disposing and comp(e._1).state == NotInGraph
      and comp(e._2).state == Blocked and comp(e._2).built))
  val witnessNoStartRecordedWhileBlocked =
    not(COMPONENTS.exists(c => s.before.get(c) == Blocked and comp(c).state == Blocked
      and comp(c).toRun and s.requests > 0 and not(AUTO_START.contains(c))))
  // The only step of a graph of one Running component, without a request,
  // that leaves it Running.
  val witnessNoRetryCountStartedAgain =
    not(COMPONENTS.exists(c => comp(c).state == Running and s.before.get(c) == Running
      and comp(c).retries == 0 and s.requests == 0
      and COMPONENTS.forall(o => o == c or comp(o).state == NotInGraph)))
  val witnessNoSettledAndRunning =
    not(graphStatus == Settled and COMPONENTS.forall(c => comp(c).state == Running))
  // Settled, nothing needs fixing, and a component is Blocked.
  val witnessNoSettledWithBlocked =
    not(graphStatus == Settled and needsFixing == Set() and COMPONENTS.exists(c => comp(c).state == Blocked))
  // Settled, and something needs fixing.
  val witnessNoSettledWithSomethingToFix = not(graphStatus == Settled and needsFixing != Set())
  val witnessNoShutdownComplete =
    not(s.shutdown and not(changing) and COMPONENTS.exists(c => comp(c).built))
  val witnessNoWaitForResource =
    not(s.resource == Released and USES.exists(c => comp(c).state == Pending and comp(c).built))
  // A component stays Running while its producer waits in Pending for the
  // resource that it was built with.
  val witnessNoRunningBehindProducerWithoutResource =
    not(s.resource == Released and INPUTS.exists(e => USES.contains(e._1)
      and comp(e._1).state == Pending and comp(e._1).built
      and comp(e._2).state == Running))
  val witnessNoRebuiltAfterResourceReturned =
    not(s.resource == Created and USES.exists(c => s.before.get(c) == Pending and comp(c).state == Creating and comp(c).built))

  // A producer waits for a resource that its own subscriber holds: the
  // subscriber's clean-up waits for a person. The list of what needs fixing
  // has that clean-up, and it holds back the producer.
  val witnessNoProducerWaitsForResourceOfItsSubscriber =
    not(not(changing) and not(s.shutdown) and INPUTS.exists(e => and {
      waitsForRelease.contains((e._1, e._2)),
      needsFixing.contains({ root: e._2, problem: CleanUpHasFailed }),
      heldBack({ root: e._2, problem: CleanUpHasFailed }).contains(e._1),
    }))
  // The clean-up is requested again and returns, the graph releases the
  // resource, and the resource can be provided again.
  val witnessNoResourceReleasedAfterCleanupAgain =
    not(s.resource == Released and s.requests == MAX_REQUESTS
      and INPUTS.exists(e => USES.contains(e._1) and USES.contains(e._2)
        and comp(e._1).state == Pending and comp(e._2).state == Pending and comp(e._2).built))

  // Witnesses: what needs fixing. Each problem is a cause while nothing is
  // in progress.
  def atRest: bool = not(changing) and not(s.shutdown)
  def isCause(problem: Problem): bool =
    atRest and COMPONENTS.exists(c => comp(c).state != NotInGraph and causesOf(c).exists(k => k.problem == problem))
  val witnessNoCauseNotAdded = not(isCause(NotAdded))
  val witnessNoCauseNoResource = not(isCause(NoResource))
  val witnessNoCauseCreationFailed = not(isCause(CreationHasFailed))
  val witnessNoCauseFailed = not(isCause(HasFailed))
  val witnessNoCauseObjectDamaged = not(isCause(ObjectDamaged))
  val witnessNoCauseCleanUpFailed = not(isCause(CleanUpHasFailed))
  val witnessNoCauseDoesNotFit = not(isCause(DoesNotFit))
  val witnessNoCauseNotToRun = not(isCause(NotToRun))
  // One component has failed, and the graph is Settled. The failure holds
  // back that component only, and every other component is Running: the
  // ones after it too.
  val witnessNoRunningAfterAFailure =
    not(graphStatus == Settled and needsFixing.exists(k => k.problem == HasFailed
      and heldBack(k) == Set(k.root)
      and COMPONENTS.forall(c => c == k.root or comp(c).state == Running)
      and INPUTS.exists(e => e._1 == k.root)))
  // A node waits for its change: the graph is Settled and nothing needs
  // fixing.
  val witnessNoNodeWaitsForItsChange =
    not(graphStatus == Settled and needsFixing == Set() and COMPONENTS.exists(c => comp(c).awaitsChange and comp(c).toRun))
  // A component is Blocked behind a producer that waits for its change.
  val witnessNoWaitBehindAChange =
    not(COMPONENTS.exists(c => comp(c).state == Blocked
      and causesOf(c).exists(k => k.root != c and k.problem == WaitsForItsChange)))
  // A producer runs while the component that takes input from it is Blocked
  // because their connection does not fit. The graph is Settled, and the
  // list names the Blocked component and holds back nothing else.
  val witnessNoRunningProducerOfMisfit =
    not(graphStatus == Settled and INPUTS.exists(e => MISFITS.contains(e)
      and comp(e._1).state == Running and comp(e._2).state == Blocked
      and needsFixing == Set({ root: e._2, problem: DoesNotFit })
      and heldBack({ root: e._2, problem: DoesNotFit }) == Set(e._2)))
  // One part of the graph needs fixing while another part runs: a problem
  // holds back its own component only, and another component is Running.
  val witnessNoRunningBesideAProblem =
    not(graphStatus == Settled and needsFixing.exists(k =>
      heldBack(k) == Set(k.root) and COMPONENTS.exists(c => c != k.root and comp(c).state == Running)))
  // One producer is not in the graph. The component that takes input from
  // it is Blocked, the list names that producer, and it holds back that
  // component only: another producer of the same component is Running.
  val witnessNoRunningBesideAnAbsentProducer =
    not(graphStatus == Settled and needsFixing.exists(k => k.problem == NotAdded
      and heldBack(k).size() == 1
      and heldBack(k).forall(c => comp(c).state == Blocked
        and producersOf(c).exists(p => p != k.root and comp(p).state == Running))))
}

// ---------------------------------------------------------------------
// Instances
// ---------------------------------------------------------------------

// A producer and a component that takes input from it. The producer is to
// run as soon as it is built; the other waits for a start request.
// check: component_state_pair invariant documentedTransitions holds
// check: component_state_pair invariant onlyAChangeOfAHostFailsAtRest holds
// check: component_state_pair invariant hooksOnlyWhereValid holds
// check: component_state_pair invariant initializationFailureOnlyFromCreating holds
// check: component_state_pair invariant stateMatchesObject holds
// check: component_state_pair invariant stoppedCanStart holds
// check: component_state_pair invariant blockedWaitsForInput holds
// check: component_state_pair invariant activeHasItsInputs holds
// check: component_state_pair invariant failureIsShown holds
// check: component_state_pair invariant damagedObjectNeverStarted holds
// check: component_state_pair invariant retiringNeverActive holds
// check: component_state_pair invariant retriesWithinLimit holds
// check: component_state_pair invariant savedStateKeptUntilRemoval holds
// check: component_state_pair invariant resourceOutlivesObjects holds
// check: component_state_pair invariant shutdownLeavesNoObject holds
// check: component_state_pair invariant nothingToFixRunsWhatItCan holds
// check: component_state_pair invariant witnessNoAdded violated -- witness
// check: component_state_pair invariant witnessNoCreate violated -- witness
// check: component_state_pair invariant witnessNoRemovalBeforeBuilt violated -- witness
// check: component_state_pair invariant witnessNoBuiltCanStart violated -- witness
// check: component_state_pair invariant witnessNoBuiltBlocked violated -- witness
// check: component_state_pair invariant witnessNoCreationFails violated -- witness
// check: component_state_pair invariant witnessNoCreateAgain violated -- witness
// check: component_state_pair invariant witnessNoRemovalAfterFailedCreation violated -- witness
// check: component_state_pair invariant witnessNoDependencyMet violated -- witness
// check: component_state_pair invariant witnessNoDisposeOfBlocked violated -- witness
// check: component_state_pair invariant witnessNoDependencyLost violated -- witness
// check: component_state_pair invariant witnessNoStart violated -- witness
// check: component_state_pair invariant witnessNoDisposeOfStopped violated -- witness
// check: component_state_pair invariant witnessNoReady violated -- witness
// check: component_state_pair invariant witnessNoPauseWhileStarting violated -- witness
// check: component_state_pair invariant witnessNoHeldWhileStarting violated -- witness
// check: component_state_pair invariant witnessNoStopWhileStarting violated -- witness
// check: component_state_pair invariant witnessNoPause violated -- witness
// check: component_state_pair invariant witnessNoHeld violated -- witness
// check: component_state_pair invariant witnessNoStop violated -- witness
// check: component_state_pair invariant witnessNoBoundary violated -- witness
// check: component_state_pair invariant witnessNoWithdrawn violated -- witness
// check: component_state_pair invariant witnessNoWithdrawnBeforeReady violated -- witness
// check: component_state_pair invariant witnessNoStopWhileQuiescing violated -- witness
// check: component_state_pair invariant witnessNoResume violated -- witness
// check: component_state_pair invariant witnessNoResumeBeforeReady violated -- witness
// check: component_state_pair invariant witnessNoStopWhileQuiesced violated -- witness
// check: component_state_pair invariant witnessNoStopped violated -- witness
// check: component_state_pair invariant witnessNoStoppedThenBlocked violated -- witness
// check: component_state_pair invariant witnessNoFailed violated -- witness
// check: component_state_pair invariant witnessNoStartAgain violated -- witness
// check: component_state_pair invariant witnessNoStopRequestOnFailed violated -- witness
// check: component_state_pair invariant witnessNoStopRequestOnFailedThenBlocked violated -- witness
// check: component_state_pair invariant witnessNoDisposeOfFailed violated -- witness
// check: component_state_pair invariant witnessNoRemoved violated -- witness
// check: component_state_pair invariant witnessNoReplacedOrShutDown violated -- witness
// check: component_state_pair invariant witnessNoStalledStop violated -- witness
// check: component_state_pair invariant witnessNoStalledDispose violated -- witness
// check: component_state_pair invariant witnessNoRetryOfStartByGraph violated -- witness
// check: component_state_pair invariant witnessNoRetryOfCreationByGraph violated -- witness
// check: component_state_pair invariant witnessNoRetriesUsedUp violated -- witness
// check: component_state_pair invariant witnessNoRetryCountStartedAgain violated -- witness
// check: component_state_pair invariant witnessNoDamagedObject violated -- witness
// check: component_state_pair invariant witnessNoDamagedObjectReplaced violated -- witness
// check: component_state_pair invariant witnessNoCleanupOfFailedInitialization violated -- witness
// check: component_state_pair invariant witnessNoAbort violated -- witness
// check: component_state_pair invariant witnessNoStopOfDependent violated -- witness
// check: component_state_pair invariant witnessNoRunningProducerOfFailedSubscriber violated -- witness
// check: component_state_pair invariant witnessNoBlockedBehindRemovedProducer violated -- witness
// check: component_state_pair invariant witnessNoStartRecordedWhileBlocked violated -- witness
// check: component_state_pair invariant witnessNoSettledAndRunning violated -- witness
// check: component_state_pair invariant witnessNoSettledWithBlocked violated -- witness
// check: component_state_pair invariant witnessNoSettledWithSomethingToFix violated -- witness
// check: component_state_pair invariant witnessNoShutdownComplete violated -- witness
// check: component_state_pair invariant everyWaitIsExplained holds
// check: component_state_pair invariant causeIsOwnOrAbsentProducerOrHeldResource holds
// check: component_state_pair invariant needsFixingMatchesTheStates holds
// check: component_state_pair invariant startedHasNoCause holds
// check: component_state_pair invariant entryHoldsBackWhatWaits holds
// check: component_state_pair invariant fixIsAValidRequest holds
// check: component_state_pair invariant witnessNoCauseNotAdded violated -- witness: a component waits for a producer that is not in the graph
// check: component_state_pair invariant witnessNoCauseCreationFailed violated -- witness
// check: component_state_pair invariant witnessNoCauseFailed violated -- witness
// check: component_state_pair invariant witnessNoCauseObjectDamaged violated -- witness
// check: component_state_pair invariant witnessNoCauseCleanUpFailed violated -- witness
// check: component_state_pair invariant witnessNoCauseNotToRun violated -- witness
// check: component_state_pair invariant witnessNoRunningBesideAProblem violated -- witness: a producer is Running while the component that takes input from it has failed
// check: component_state_pair invariant noStartOrStopAfterFailedCreation holds
// check: component_state_pair invariant onlyAPendingNodeWaitsForItsChange holds
// check: component_state_pair invariant witnessNoNodeWaitsForItsChange violated -- witness: a node waits for its change, the graph is Settled and nothing needs fixing
// check: component_state_pair invariant witnessNoWaitBehindAChange violated -- witness: a component is Blocked behind a producer that waits for its change
// check: component_state_pair invariant witnessNoRunningBeforeItsProducer violated -- witness: the component after a producer is Running before the producer was built
// check: component_state_pair invariant witnessNoRunningBehindStoppedProducer violated -- witness: the producer was stopped by request and the component after it is Running; the graph is Settled and nothing needs fixing
// check: component_state_pair invariant witnessNoRunningBehindFailedProducer violated -- witness: the producer has failed and the component after it is Running
// check: component_state_pair invariant witnessNoStartRecordedBeforeBuilt violated -- witness: a start request before the object is built records that the component is to run
// check: component_state_pair invariant witnessNoStopRecordedBeforeBuilt violated -- witness: a stop request before the object is built records that the component is not to run
// check: component_state_pair invariant witnessNoStopReplacesDamagedObject violated -- witness: a stop request for a failed component with a damaged object replaces the object
// check: component_state_pair invariant witnessNoStalledCleanupOfFailedCreation violated -- witness: the clean-up of a failed creation fails as often as the limit allows and waits for a request
// check: component_state_pair invariant oneStepChangesOneComponent holds
// check: component_state_pair invariant callNamesTheStateBefore holds
// check: component_state_pair invariant stoppingCallsStop holds
// check: component_state_pair invariant onlyAFailureAborts holds
// check: component_state_pair invariant graphCountsItsRetries holds
// check: component_state_pair invariant creationFailedAfterItsCleanup holds
// check: component_state_pair invariant removalErasesSavedState holds
// check: component_state_pair invariant aProducerThatLeavesBlocksItsSubscribers holds
// check: component_state_pair invariant aRemovalThatWaitsIsACauseForItsSubscribers holds
// check: component_state_pair invariant noStartOrStopWhileItStops holds
// check: component_state_pair invariant aRequestForWhatIsAlreadySoChangesNothing holds
// check: component_state_pair invariant witnessNoBlockedBehindARemovalThatWaits violated -- witness: the `stop` of a producer that is removed has failed for good, the component after it is Blocked, and the list names the clean-up of the producer
// check: component_state_pair invariant witnessNoStartOfARunningComponent violated -- witness: a start request for a component that runs is answered, and nothing happens
// check: component_state_pair invariant witnessNoStartOfAStartingComponent violated -- witness: the same for a component that starts
// check: component_state_pair invariant witnessNoStartOfAComponentThatIsNotBuilt violated -- witness: the same for a component that is not built yet and is to run already
// check: component_state_pair invariant witnessNoStopOfAStoppedComponent violated -- witness: a stop request for a component that is Stopped and is not to run is answered, and nothing happens
// check: component_state_pair invariant witnessNoStopOfABlockedComponent violated -- witness: the same for a component that is Blocked
// check: component_state_pair invariant witnessNoStopOfAComponentThatIsNotBuilt violated -- witness: the same for a component that is not built yet
// check: component_state_pair temporal theGraphSettles holds
// check: component_state_pair temporal everyStopReturns holds
// check: component_state_pair temporal everyRemovalEnds holds
// check: component_state_pair temporal everyShutdownEnds holds
// check: component_state_pair temporal theGraphSettlesWithNoStepTaken violated -- witness: a component is added, and then no step is taken
module component_state_pair {
  import component_state(
    N = 2,
    INPUTS = Set((0, 1)),
    MISFITS = Set(),
    USES = Set(),
    AUTO_START = Set(0),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 3,
    MAX_FAULTS = 3
  ).*
}

// A chain of three. A failure or a stop of one component changes the state
// of no component after it. A removal blocks the next one only.
// check: component_state_chain invariant documentedTransitions holds
// check: component_state_chain invariant onlyAChangeOfAHostFailsAtRest holds
// check: component_state_chain invariant hooksOnlyWhereValid holds
// check: component_state_chain invariant initializationFailureOnlyFromCreating holds
// check: component_state_chain invariant stateMatchesObject holds
// check: component_state_chain invariant stoppedCanStart holds
// check: component_state_chain invariant blockedWaitsForInput holds
// check: component_state_chain invariant activeHasItsInputs holds
// check: component_state_chain invariant failureIsShown holds
// check: component_state_chain invariant damagedObjectNeverStarted holds
// check: component_state_chain invariant retiringNeverActive holds
// check: component_state_chain invariant retriesWithinLimit holds
// check: component_state_chain invariant savedStateKeptUntilRemoval holds
// check: component_state_chain invariant resourceOutlivesObjects holds
// check: component_state_chain invariant shutdownLeavesNoObject holds
// check: component_state_chain invariant nothingToFixRunsWhatItCan holds
// check: component_state_chain invariant witnessNoStopOfDependent violated -- witness
// check: component_state_chain invariant witnessNoStartOfABlockedComponent violated -- witness: a start request for a component that is Blocked and is to run already is answered, and nothing happens
// check: component_state_chain invariant witnessNoBlockedBehindARemovalThatWaits violated -- witness: `orders` is removed and its `stop` fails for good: `big-orders` is Blocked, and `email` is not held back
// check: component_state_chain invariant witnessNoStoppedThenBlocked violated -- witness
// check: component_state_chain invariant witnessNoBlockedBehindRemovedProducer violated -- witness
// check: component_state_chain invariant witnessNoSettledAndRunning violated -- witness
// check: component_state_chain invariant witnessNoSettledWithBlocked violated -- witness
// check: component_state_chain invariant everyWaitIsExplained holds
// check: component_state_chain invariant causeIsOwnOrAbsentProducerOrHeldResource holds
// check: component_state_chain invariant needsFixingMatchesTheStates holds
// check: component_state_chain invariant startedHasNoCause holds
// check: component_state_chain invariant entryHoldsBackWhatWaits holds
// check: component_state_chain invariant fixIsAValidRequest holds
// check: component_state_chain invariant witnessNoRunningAfterAFailure violated -- witness: one component of the chain has failed, the failure holds back that component only, and the others are Running
// check: component_state_chain invariant witnessNoRunningBehindStoppedProducer violated -- witness: a component is Running behind a producer that was stopped by request, and nothing needs fixing
// check: component_state_chain invariant noStartOrStopAfterFailedCreation holds
// check: component_state_chain invariant onlyAPendingNodeWaitsForItsChange holds
// check: component_state_chain invariant witnessNoRunningBeforeItsProducer violated -- witness
// check: component_state_chain invariant oneStepChangesOneComponent holds
// check: component_state_chain invariant callNamesTheStateBefore holds
// check: component_state_chain invariant stoppingCallsStop holds
// check: component_state_chain invariant onlyAFailureAborts holds
// check: component_state_chain invariant graphCountsItsRetries holds
// check: component_state_chain invariant creationFailedAfterItsCleanup holds
// check: component_state_chain invariant removalErasesSavedState holds
// check: component_state_chain invariant aProducerThatLeavesBlocksItsSubscribers holds
// check: component_state_chain invariant aRemovalThatWaitsIsACauseForItsSubscribers holds
// check: component_state_chain invariant noStartOrStopWhileItStops holds
// check: component_state_chain invariant aRequestForWhatIsAlreadySoChangesNothing holds
module component_state_chain {
  import component_state(
    N = 3,
    INPUTS = Set((0, 1), (1, 2)),
    MISFITS = Set(),
    USES = Set(),
    AUTO_START = Set(0, 1, 2),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 2,
    MAX_FAULTS = 2
  ).*
}

// One component that takes input from two producers: it can start only
// while both are in the graph, and it stops when the removal of either
// begins.
// check: component_state_fan_in invariant documentedTransitions holds
// check: component_state_fan_in invariant onlyAChangeOfAHostFailsAtRest holds
// check: component_state_fan_in invariant hooksOnlyWhereValid holds
// check: component_state_fan_in invariant initializationFailureOnlyFromCreating holds
// check: component_state_fan_in invariant stateMatchesObject holds
// check: component_state_fan_in invariant stoppedCanStart holds
// check: component_state_fan_in invariant blockedWaitsForInput holds
// check: component_state_fan_in invariant activeHasItsInputs holds
// check: component_state_fan_in invariant failureIsShown holds
// check: component_state_fan_in invariant damagedObjectNeverStarted holds
// check: component_state_fan_in invariant retiringNeverActive holds
// check: component_state_fan_in invariant retriesWithinLimit holds
// check: component_state_fan_in invariant savedStateKeptUntilRemoval holds
// check: component_state_fan_in invariant resourceOutlivesObjects holds
// check: component_state_fan_in invariant shutdownLeavesNoObject holds
// check: component_state_fan_in invariant nothingToFixRunsWhatItCan holds
// check: component_state_fan_in invariant witnessNoStopOfDependent violated -- witness
// check: component_state_fan_in invariant witnessNoBuiltBlocked violated -- witness
// check: component_state_fan_in invariant witnessNoDependencyLost violated -- witness
// check: component_state_fan_in invariant witnessNoSettledAndRunning violated -- witness
// check: component_state_fan_in invariant witnessNoSettledWithBlocked violated -- witness
// check: component_state_fan_in invariant everyWaitIsExplained holds
// check: component_state_fan_in invariant causeIsOwnOrAbsentProducerOrHeldResource holds
// check: component_state_fan_in invariant needsFixingMatchesTheStates holds
// check: component_state_fan_in invariant startedHasNoCause holds
// check: component_state_fan_in invariant entryHoldsBackWhatWaits holds
// check: component_state_fan_in invariant fixIsAValidRequest holds
// check: component_state_fan_in invariant witnessNoRunningBesideAnAbsentProducer violated -- witness: one producer is not in the graph, the subscriber is Blocked and the list names that producer, and the other producer is Running
// check: component_state_fan_in invariant noStartOrStopAfterFailedCreation holds
// check: component_state_fan_in invariant onlyAPendingNodeWaitsForItsChange holds
// check: component_state_fan_in invariant oneStepChangesOneComponent holds
// check: component_state_fan_in invariant callNamesTheStateBefore holds
// check: component_state_fan_in invariant stoppingCallsStop holds
// check: component_state_fan_in invariant onlyAFailureAborts holds
// check: component_state_fan_in invariant graphCountsItsRetries holds
// check: component_state_fan_in invariant creationFailedAfterItsCleanup holds
// check: component_state_fan_in invariant removalErasesSavedState holds
// check: component_state_fan_in invariant aProducerThatLeavesBlocksItsSubscribers holds
// check: component_state_fan_in invariant aRemovalThatWaitsIsACauseForItsSubscribers holds
// check: component_state_fan_in invariant noStartOrStopWhileItStops holds
// check: component_state_fan_in invariant aRequestForWhatIsAlreadySoChangesNothing holds
module component_state_fan_in {
  import component_state(
    N = 3,
    INPUTS = Set((0, 2), (1, 2)),
    MISFITS = Set(),
    USES = Set(),
    AUTO_START = Set(0, 1, 2),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 2,
    MAX_FAULTS = 2
  ).*
}

// One component with a limit of two retries.
// check: component_state_retries invariant documentedTransitions holds
// check: component_state_retries invariant onlyAChangeOfAHostFailsAtRest holds
// check: component_state_retries invariant hooksOnlyWhereValid holds
// check: component_state_retries invariant initializationFailureOnlyFromCreating holds
// check: component_state_retries invariant stateMatchesObject holds
// check: component_state_retries invariant stoppedCanStart holds
// check: component_state_retries invariant blockedWaitsForInput holds
// check: component_state_retries invariant activeHasItsInputs holds
// check: component_state_retries invariant failureIsShown holds
// check: component_state_retries invariant damagedObjectNeverStarted holds
// check: component_state_retries invariant retiringNeverActive holds
// check: component_state_retries invariant retriesWithinLimit holds
// check: component_state_retries invariant savedStateKeptUntilRemoval holds
// check: component_state_retries invariant resourceOutlivesObjects holds
// check: component_state_retries invariant shutdownLeavesNoObject holds
// check: component_state_retries invariant nothingToFixRunsWhatItCan holds
// check: component_state_retries invariant witnessNoStalledStop violated -- witness
// check: component_state_retries invariant witnessNoStalledDispose violated -- witness
// check: component_state_retries invariant witnessNoRetryOfStartByGraph violated -- witness
// check: component_state_retries invariant witnessNoRetryOfCreationByGraph violated -- witness
// check: component_state_retries invariant witnessNoRetriesUsedUp violated -- witness
// check: component_state_retries invariant witnessNoRetryCountStartedAgain violated -- witness
// check: component_state_retries invariant witnessNoDamagedObjectReplaced violated -- witness
// check: component_state_retries invariant everyWaitIsExplained holds
// check: component_state_retries invariant causeIsOwnOrAbsentProducerOrHeldResource holds
// check: component_state_retries invariant needsFixingMatchesTheStates holds
// check: component_state_retries invariant startedHasNoCause holds
// check: component_state_retries invariant entryHoldsBackWhatWaits holds
// check: component_state_retries invariant fixIsAValidRequest holds
// check: component_state_retries invariant noStartOrStopAfterFailedCreation holds
// check: component_state_retries invariant onlyAPendingNodeWaitsForItsChange holds
// check: component_state_retries invariant witnessNoStalledCleanupOfFailedCreation violated -- witness
// check: component_state_retries invariant oneStepChangesOneComponent holds
// check: component_state_retries invariant callNamesTheStateBefore holds
// check: component_state_retries invariant stoppingCallsStop holds
// check: component_state_retries invariant onlyAFailureAborts holds
// check: component_state_retries invariant graphCountsItsRetries holds
// check: component_state_retries invariant creationFailedAfterItsCleanup holds
// check: component_state_retries invariant removalErasesSavedState holds
// check: component_state_retries invariant aProducerThatLeavesBlocksItsSubscribers holds
// check: component_state_retries invariant aRemovalThatWaitsIsACauseForItsSubscribers holds
// check: component_state_retries invariant noStartOrStopWhileItStops holds
// check: component_state_retries invariant aRequestForWhatIsAlreadySoChangesNothing holds
// check: component_state_retries invariant witnessNoRetryOfStartBeforeAnyRequest violated -- witness
// check: component_state_retries invariant witnessNoStopRecordedWhileStarted violated -- witness: a stop request for a started component records that the component is not to run
// check: component_state_retries temporal theGraphSettles holds
// check: component_state_retries temporal everyStopReturns holds
// check: component_state_retries temporal everyRemovalEnds holds
// check: component_state_retries temporal everyShutdownEnds holds
// check: component_state_retries temporal startRequestCountsFromZero holds
module component_state_retries {
  import component_state(
    N = 1,
    INPUTS = Set(),
    MISFITS = Set(),
    USES = Set(),
    AUTO_START = Set(0),
    RETRY_LIMIT = 2,
    MAX_REQUESTS = 3,
    MAX_FAULTS = 4
  ).*
}

// A producer that is built with the resource, and a component that takes
// input from it.
// check: component_state_resource invariant documentedTransitions holds
// check: component_state_resource invariant onlyAChangeOfAHostFailsAtRest holds
// check: component_state_resource invariant hooksOnlyWhereValid holds
// check: component_state_resource invariant initializationFailureOnlyFromCreating holds
// check: component_state_resource invariant stateMatchesObject holds
// check: component_state_resource invariant stoppedCanStart holds
// check: component_state_resource invariant blockedWaitsForInput holds
// check: component_state_resource invariant activeHasItsInputs holds
// check: component_state_resource invariant failureIsShown holds
// check: component_state_resource invariant damagedObjectNeverStarted holds
// check: component_state_resource invariant retiringNeverActive holds
// check: component_state_resource invariant retriesWithinLimit holds
// check: component_state_resource invariant savedStateKeptUntilRemoval holds
// check: component_state_resource invariant resourceOutlivesObjects holds
// check: component_state_resource invariant shutdownLeavesNoObject holds
// check: component_state_resource invariant nothingToFixRunsWhatItCan holds
// check: component_state_resource invariant witnessNoWaitForResource violated -- witness
// check: component_state_resource invariant witnessNoRunningBehindProducerWithoutResource violated -- witness: the producer waits in Pending for the resource, and the component after it stays Running
// check: component_state_resource invariant witnessNoRebuiltAfterResourceReturned violated -- witness
// check: component_state_resource invariant witnessNoReplacedOrShutDown violated -- witness
// check: component_state_resource invariant witnessNoSettledWithSomethingToFix violated -- witness
// check: component_state_resource invariant witnessNoSettledAndRunning violated -- witness
// check: component_state_resource invariant everyWaitIsExplained holds
// check: component_state_resource invariant causeIsOwnOrAbsentProducerOrHeldResource holds
// check: component_state_resource invariant needsFixingMatchesTheStates holds
// check: component_state_resource invariant startedHasNoCause holds
// check: component_state_resource invariant entryHoldsBackWhatWaits holds
// check: component_state_resource invariant fixIsAValidRequest holds
// check: component_state_resource invariant heldResourceHasAFix holds
// check: component_state_resource invariant witnessNoCauseNoResource violated -- witness
// check: component_state_resource invariant noStartOrStopAfterFailedCreation holds
// check: component_state_resource invariant onlyAPendingNodeWaitsForItsChange holds
// check: component_state_resource invariant oneStepChangesOneComponent holds
// check: component_state_resource invariant callNamesTheStateBefore holds
// check: component_state_resource invariant stoppingCallsStop holds
// check: component_state_resource invariant onlyAFailureAborts holds
// check: component_state_resource invariant graphCountsItsRetries holds
// check: component_state_resource invariant creationFailedAfterItsCleanup holds
// check: component_state_resource invariant removalErasesSavedState holds
// check: component_state_resource invariant aProducerThatLeavesBlocksItsSubscribers holds
// check: component_state_resource invariant aRemovalThatWaitsIsACauseForItsSubscribers holds
// check: component_state_resource invariant noStartOrStopWhileItStops holds
// check: component_state_resource invariant aRequestForWhatIsAlreadySoChangesNothing holds
// check: component_state_resource temporal theGraphSettles holds
// check: component_state_resource temporal everyStopReturns holds
// check: component_state_resource temporal everyRemovalEnds holds
// check: component_state_resource temporal everyShutdownEnds holds
module component_state_resource {
  import component_state(
    N = 2,
    INPUTS = Set((0, 1)),
    MISFITS = Set(),
    USES = Set(0),
    AUTO_START = Set(0, 1),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 3,
    MAX_FAULTS = 1
  ).*
}

// A producer and the component that takes input from it, both built with
// the resource. When the resource is removed and the subscriber does not
// clean up, the subscriber holds the resource and its producer waits.
// check: component_state_shared invariant documentedTransitions holds
// check: component_state_shared invariant onlyAChangeOfAHostFailsAtRest holds
// check: component_state_shared invariant hooksOnlyWhereValid holds
// check: component_state_shared invariant initializationFailureOnlyFromCreating holds
// check: component_state_shared invariant stateMatchesObject holds
// check: component_state_shared invariant stoppedCanStart holds
// check: component_state_shared invariant blockedWaitsForInput holds
// check: component_state_shared invariant activeHasItsInputs holds
// check: component_state_shared invariant failureIsShown holds
// check: component_state_shared invariant damagedObjectNeverStarted holds
// check: component_state_shared invariant retiringNeverActive holds
// check: component_state_shared invariant retriesWithinLimit holds
// check: component_state_shared invariant savedStateKeptUntilRemoval holds
// check: component_state_shared invariant resourceOutlivesObjects holds
// check: component_state_shared invariant shutdownLeavesNoObject holds
// check: component_state_shared invariant nothingToFixRunsWhatItCan holds
// check: component_state_shared invariant everyWaitIsExplained holds
// check: component_state_shared invariant causeIsOwnOrAbsentProducerOrHeldResource holds
// check: component_state_shared invariant needsFixingMatchesTheStates holds
// check: component_state_shared invariant startedHasNoCause holds
// check: component_state_shared invariant entryHoldsBackWhatWaits holds
// check: component_state_shared invariant fixIsAValidRequest holds
// check: component_state_shared invariant noStartOrStopAfterFailedCreation holds
// check: component_state_shared invariant onlyAPendingNodeWaitsForItsChange holds
// check: component_state_shared invariant heldResourceHasAFix holds
// check: component_state_shared invariant witnessNoProducerWaitsForResourceOfItsSubscriber violated -- witness: the subscriber's clean-up waits for a person, the producer waits in Pending for the resource, and the list of what needs fixing names the subscriber's clean-up as what holds the producer back
// check: component_state_shared invariant witnessNoResourceReleasedAfterCleanupAgain violated -- witness: the clean-up is requested again, and the graph then releases the resource
// check: component_state_shared invariant witnessNoCauseCleanUpFailed violated -- witness
// check: component_state_shared invariant oneStepChangesOneComponent holds
// check: component_state_shared invariant callNamesTheStateBefore holds
// check: component_state_shared invariant stoppingCallsStop holds
// check: component_state_shared invariant onlyAFailureAborts holds
// check: component_state_shared invariant graphCountsItsRetries holds
// check: component_state_shared invariant creationFailedAfterItsCleanup holds
// check: component_state_shared invariant removalErasesSavedState holds
// check: component_state_shared invariant aProducerThatLeavesBlocksItsSubscribers holds
// check: component_state_shared invariant aRemovalThatWaitsIsACauseForItsSubscribers holds
// check: component_state_shared invariant noStartOrStopWhileItStops holds
// check: component_state_shared invariant aRequestForWhatIsAlreadySoChangesNothing holds
// check: component_state_shared temporal theGraphSettles holds
// check: component_state_shared temporal everyStopReturns holds
// check: component_state_shared temporal everyRemovalEnds holds
// check: component_state_shared temporal everyShutdownEnds holds
module component_state_shared {
  import component_state(
    N = 2,
    INPUTS = Set((0, 1)),
    MISFITS = Set(),
    USES = Set(0, 1),
    AUTO_START = Set(0, 1),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 4,
    MAX_FAULTS = 2
  ).*
}

// A producer and a component that takes input from it through a connection
// that does not fit. The graph accepts both. The producer runs, the other
// component is Blocked, and the list of what needs fixing names it until the
// definition of one of them changes.
// check: component_state_misfit invariant documentedTransitions holds
// check: component_state_misfit invariant onlyAChangeOfAHostFailsAtRest holds
// check: component_state_misfit invariant hooksOnlyWhereValid holds
// check: component_state_misfit invariant initializationFailureOnlyFromCreating holds
// check: component_state_misfit invariant stateMatchesObject holds
// check: component_state_misfit invariant stoppedCanStart holds
// check: component_state_misfit invariant blockedWaitsForInput holds
// check: component_state_misfit invariant activeHasItsInputs holds
// check: component_state_misfit invariant failureIsShown holds
// check: component_state_misfit invariant damagedObjectNeverStarted holds
// check: component_state_misfit invariant retiringNeverActive holds
// check: component_state_misfit invariant retriesWithinLimit holds
// check: component_state_misfit invariant savedStateKeptUntilRemoval holds
// check: component_state_misfit invariant resourceOutlivesObjects holds
// check: component_state_misfit invariant shutdownLeavesNoObject holds
// check: component_state_misfit invariant nothingToFixRunsWhatItCan holds
// check: component_state_misfit invariant everyWaitIsExplained holds
// check: component_state_misfit invariant causeIsOwnOrAbsentProducerOrHeldResource holds
// check: component_state_misfit invariant needsFixingMatchesTheStates holds
// check: component_state_misfit invariant startedHasNoCause holds
// check: component_state_misfit invariant entryHoldsBackWhatWaits holds
// check: component_state_misfit invariant fixIsAValidRequest holds
// check: component_state_misfit invariant witnessNoCauseDoesNotFit violated -- witness
// check: component_state_misfit invariant witnessNoRunningProducerOfMisfit violated -- witness: a component whose connection does not fit never holds back its producer
// check: component_state_misfit invariant witnessNoRunningBesideAProblem violated -- witness
// check: component_state_misfit invariant witnessNoSettledWithSomethingToFix violated -- witness
// check: component_state_misfit invariant noStartOrStopAfterFailedCreation holds
// check: component_state_misfit invariant onlyAPendingNodeWaitsForItsChange holds
// check: component_state_misfit invariant oneStepChangesOneComponent holds
// check: component_state_misfit invariant callNamesTheStateBefore holds
// check: component_state_misfit invariant stoppingCallsStop holds
// check: component_state_misfit invariant onlyAFailureAborts holds
// check: component_state_misfit invariant graphCountsItsRetries holds
// check: component_state_misfit invariant creationFailedAfterItsCleanup holds
// check: component_state_misfit invariant removalErasesSavedState holds
// check: component_state_misfit invariant aProducerThatLeavesBlocksItsSubscribers holds
// check: component_state_misfit invariant aRemovalThatWaitsIsACauseForItsSubscribers holds
// check: component_state_misfit invariant noStartOrStopWhileItStops holds
// check: component_state_misfit invariant aRequestForWhatIsAlreadySoChangesNothing holds
// check: component_state_misfit temporal theGraphSettles holds
// check: component_state_misfit temporal everyStopReturns holds
// check: component_state_misfit temporal everyRemovalEnds holds
// check: component_state_misfit temporal everyShutdownEnds holds
module component_state_misfit {
  import component_state(
    N = 2,
    INPUTS = Set((0, 1)),
    MISFITS = Set((0, 1)),
    USES = Set(),
    AUTO_START = Set(0, 1),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 2,
    MAX_FAULTS = 1
  ).*
}

// Two components with no connection between them. A problem of one says
// nothing about the other: one needs fixing while the other is Running, and
// the graph is Settled.
// check: component_state_apart invariant documentedTransitions holds
// check: component_state_apart invariant onlyAChangeOfAHostFailsAtRest holds
// check: component_state_apart invariant hooksOnlyWhereValid holds
// check: component_state_apart invariant initializationFailureOnlyFromCreating holds
// check: component_state_apart invariant stateMatchesObject holds
// check: component_state_apart invariant stoppedCanStart holds
// check: component_state_apart invariant blockedWaitsForInput holds
// check: component_state_apart invariant activeHasItsInputs holds
// check: component_state_apart invariant failureIsShown holds
// check: component_state_apart invariant damagedObjectNeverStarted holds
// check: component_state_apart invariant retiringNeverActive holds
// check: component_state_apart invariant retriesWithinLimit holds
// check: component_state_apart invariant savedStateKeptUntilRemoval holds
// check: component_state_apart invariant resourceOutlivesObjects holds
// check: component_state_apart invariant shutdownLeavesNoObject holds
// check: component_state_apart invariant nothingToFixRunsWhatItCan holds
// check: component_state_apart invariant everyWaitIsExplained holds
// check: component_state_apart invariant causeIsOwnOrAbsentProducerOrHeldResource holds
// check: component_state_apart invariant needsFixingMatchesTheStates holds
// check: component_state_apart invariant startedHasNoCause holds
// check: component_state_apart invariant entryHoldsBackWhatWaits holds
// check: component_state_apart invariant fixIsAValidRequest holds
// check: component_state_apart invariant witnessNoRunningBesideAProblem violated -- witness: one component has failed and the other, which has no connection to it, is Running
// check: component_state_apart invariant witnessNoSettledWithSomethingToFix violated -- witness
// check: component_state_apart invariant witnessNoSettledAndRunning violated -- witness
// check: component_state_apart invariant noStartOrStopAfterFailedCreation holds
// check: component_state_apart invariant onlyAPendingNodeWaitsForItsChange holds
// check: component_state_apart invariant oneStepChangesOneComponent holds
// check: component_state_apart invariant callNamesTheStateBefore holds
// check: component_state_apart invariant stoppingCallsStop holds
// check: component_state_apart invariant onlyAFailureAborts holds
// check: component_state_apart invariant graphCountsItsRetries holds
// check: component_state_apart invariant creationFailedAfterItsCleanup holds
// check: component_state_apart invariant removalErasesSavedState holds
// check: component_state_apart invariant aProducerThatLeavesBlocksItsSubscribers holds
// check: component_state_apart invariant aRemovalThatWaitsIsACauseForItsSubscribers holds
// check: component_state_apart invariant noStartOrStopWhileItStops holds
// check: component_state_apart invariant aRequestForWhatIsAlreadySoChangesNothing holds
// check: component_state_apart temporal theGraphSettles holds
// check: component_state_apart temporal everyStopReturns holds
// check: component_state_apart temporal everyRemovalEnds holds
// check: component_state_apart temporal everyShutdownEnds holds
module component_state_apart {
  import component_state(
    N = 2,
    INPUTS = Set(),
    MISFITS = Set(),
    USES = Set(),
    AUTO_START = Set(0, 1),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 2,
    MAX_FAULTS = 1
  ).*
}

// Things finish, on three components: `orders` (0) -> `big-orders` (1) ->
// `email` (2), with one request and one failure. The whole-run checks need
// far more time than the others, so they have this small example of their
// own. The examples of two components carry them too.
// check: component_state_chain_finish temporal theGraphSettles holds
// check: component_state_chain_finish temporal everyStopReturns holds
// check: component_state_chain_finish temporal everyRemovalEnds holds
// check: component_state_chain_finish temporal everyShutdownEnds holds
module component_state_chain_finish {
  import component_state(
    N = 3,
    INPUTS = Set((0, 1), (1, 2)),
    MISFITS = Set(),
    USES = Set(),
    AUTO_START = Set(0, 1, 2),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 1,
    MAX_FAULTS = 1
  ).*
}
