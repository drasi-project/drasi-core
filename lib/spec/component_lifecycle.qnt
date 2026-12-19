// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// Component lifecycle: one component identity that the graph controller
// creates, activates, pauses, resumes, stops and retires, across successive
// construction generations and operation epochs.
//
// What it describes (DrasiLib files and symbols):
// - lib/src/graph/component/contract.rs: the six `Component` hooks
//   (`initialize`, `start`, `pause`, `resume`, `stop`, `dispose`) and their
//   documented contracts; the processing calls (`Source::next`,
//   `ContinuousModel::transform`, `Reaction::handle`, `Service::run`) as one
//   kind of call.
// - lib/src/graph/component/hooks.rs and
//   components/contracts/src/component/lifecycle.rs: `DisposeContext`
//   (`reason()`, `intent()`, `attempt()`), `DisposeReason`, `StateIntent`,
//   `DisposeReason::validate`, `StopMode`; `FailureKind::is_retryable`.
// - lib/src/graph/component/lifecycle.rs: `RealizationState`,
//   `ComponentLifecycle`, `ComponentHealth`, `FailurePhase`,
//   `FailureDisposition`, `ComponentGeneration`, `OperationEpoch`,
//   `ComponentFailure::cleared_by_stop`, `ObservedComponent::record_stopped`,
//   `acknowledge_stopped` and `retried_by_reconciliation`,
//   `GraphError::failure_disposition` (`StopTimeout` is retryable;
//   `ComponentPanic` and `ComponentInterrupted` are terminal and damage the
//   generation).
// - lib/src/graph/engine/controller/: `Operation` and `Active` (states.rs);
//   `Operations::launch_guarded`, the Create, Start, Process, Stop and
//   Dispose task bodies and their deadlines (launch.rs); `InstanceSlot`,
//   `Instance` (`attempted`, `initialization_attempted`, `initialized`,
//   `processing_paused`, `disposal_started`, `disposed`, `dispose_attempts`,
//   `retirement`) and `quarantine` (instance.rs); `Operations::complete` and
//   its generation and epoch fence, and `fail_operation` (completion.rs);
//   `begin_start` and `decide_start_members` for one member (start.rs);
//   `begin_stop_reply` and `advance_stop` (stop.rs); `pause_for_drain` and
//   `resume_quiescing` (drain.rs); `defer_creation` and the readiness
//   promotion of `advance_additions` (additions.rs); `Command::Start` and
//   `Command::Stop`, which release and set `Graph::deferred_activation`,
//   and `Command::Health` fencing (event_loop.rs); `HandleRequest::validate`
//   and the handle's start and stop (handle_requests.rs);
//   `stop_instance` (reconcile/waits.rs), the commit of a new generation
//   (reconcile/commit.rs) and the `Retry` and replacement rules
//   (reconcile/preview.rs).
// - lib/src/graph/control.rs: per-generation readiness of the control plane
//   (`ComponentControl::ready`, `reset_ready`, `is_ready`, the attachment's
//   generation check).
// - lib/src/graph/runtime/events.rs: `observed_status`, the ComponentStatus
//   derivation.
// - Maintainers guide: "Six lifecycle hooks with typed contexts", "Pausing
//   waits for every worker to reach a boundary", "Returned failures belong to
//   nodes, not the controller", "Stale work cannot act on a replacement",
//   "Cancellation must not lose cleanup", "Graceful stop and forced
//   cancellation", "States", "Lifecycle budgets".
//
// The environment is the component, an abstract implementation of its role's
// trait: each hook may succeed, fail retryably or terminally, panic, or hang
// until its operation's deadline or an abort ends it; processing may fail; a
// component may need readiness confirmation and confirm it; it may report
// health and retry a delivery in place; slow callbacks and handles of a
// replaced generation may still act. Users and reconciliation request
// starts, stops, quiesce drains, retries, replacements, removals and
// shutdown.
//
// Abstracted away: data, pipes, connections and other components (a start
// decides this one member: no producer, readiness or binding dependency);
// graceful drains before a stop (a stop aborts processing; the hooks that run
// are the same); feedback drains; live updates (Reconfigure, update
// confirmation); source exhaustion; forced cancellation and failure
// propagation; graph-wide shutdown ordering (a shutdown is this component's
// final dispose); resources; start and stop reports; a caller's own deadline
// (its `LifecycleTimeout` leaves the operation owned and running);
// supplied (already constructed) components: creation always runs a
// factory, and an abort lands in a hook, not between them. The controller
// handles an operation's completion when its task ends: it launches no other
// operation for the component while one is active, so a completion always
// finds its own operation (the epoch check is a second line of defence).
// The stale work modeled is health reports, readiness callbacks and handle
// starts of earlier generations or operations.
//
// Enumerations are strings named as in DrasiLib (`pure val Running =
// "Running"`); a variant with a payload is a record with a flag. This keeps
// the model's types small, which keeps its translation for TLC fast.
//
// Bounds: MAX_GENERATIONS generations, MAX_REQUESTS lifecycle requests and
// MAX_MESSAGES reports, stale callbacks, stale handle commands and in-place
// delivery retries, fixed by the instances at the end of the file.

module component_lifecycle {
  // ------------------------------------------------------------------
  // Constants
  // ------------------------------------------------------------------

  // Behaviour switch: a start refuses an activation that a failed or
  // cancelled start left unsettled, until a stop settles it.
  // `decide_start_members` decides a Failed member whose activation was
  // attempted as Blocked, and the Start task refuses it ("unfinished
  // activation must be stopped before reactivation"). False is the behaviour
  // that f6eebd313 fixed in DrasiLib's reaction manager, where a failed start
  // was started again without being stopped first.
  const SETTLE_BEFORE_RESTART: bool
  // Construction generations of the identity: the first and its replacements.
  const MAX_GENERATIONS: int
  // Start, stop, quiesce, withdrawn quiesce, retry, replace, remove, shutdown.
  const MAX_REQUESTS: int
  // Health reports, readiness callbacks and handle commands of replaced
  // generations, and in-place delivery retries.
  const MAX_MESSAGES: int

  // ------------------------------------------------------------------
  // DrasiLib types
  // ------------------------------------------------------------------

  type RealizationState = str
  pure val Pending: RealizationState = "Pending"
  pure val Creating: RealizationState = "Creating"
  pure val Created: RealizationState = "Created"
  pure val Blocked: RealizationState = "Blocked"
  pure val CreationFailed: RealizationState = "CreationFailed"

  type ComponentLifecycle = str
  pure val Stopped: ComponentLifecycle = "Stopped"
  pure val Starting: ComponentLifecycle = "Starting"
  pure val Running: ComponentLifecycle = "Running"
  pure val Quiescing: ComponentLifecycle = "Quiescing"
  pure val Quiesced: ComponentLifecycle = "Quiesced"
  pure val Stopping: ComponentLifecycle = "Stopping"
  pure val Failed: ComponentLifecycle = "Failed"

  type ComponentHealth = str
  pure val Unknown: ComponentHealth = "Unknown"
  pure val Healthy: ComponentHealth = "Healthy"
  pure val Degraded: ComponentHealth = "Degraded"
  pure val Unavailable: ComponentHealth = "Unavailable"

  // FailurePhase::Stop and FailurePhase::Removal are named StopPhase and
  // RemovalPhase here, apart from Operation::Stop and DisposeReason::Removal.
  type FailurePhase = str
  pure val Creation: FailurePhase = "Creation"
  pure val Activation: FailurePhase = "Activation"
  pure val Processing: FailurePhase = "Processing"
  pure val StopPhase: FailurePhase = "Stop"
  pure val RemovalPhase: FailurePhase = "Removal"

  type FailureDisposition = str
  pure val Retryable: FailureDisposition = "Retryable"
  pure val Terminal: FailureDisposition = "Terminal"

  // `ObservedComponent::failure`. `damage`: its cause damages the generation
  // (`damages_generation`).
  type Failure = { recorded: bool, phase: FailurePhase, disposition: FailureDisposition, damage: bool }
  pure val NO_FAILURE: Failure = { recorded: false, phase: "", disposition: "", damage: false }
  pure def failure(phase: FailurePhase, disposition: FailureDisposition, damage: bool): Failure =
    { recorded: true, phase: phase, disposition: disposition, damage: damage }

  type DisposeReason = str
  pure val Shutdown: DisposeReason = "Shutdown"
  pure val Removal: DisposeReason = "Removal"
  pure val Replacement: DisposeReason = "Replacement"
  pure val InitializationFailure: DisposeReason = "InitializationFailure"

  type StateIntent = str
  pure val Preserve: StateIntent = "Preserve"
  pure val Erase: StateIntent = "Erase"

  // The reason and intent of a Dispose (`Retirement`), or none.
  type Retirement = { reason: DisposeReason, intent: StateIntent }
  pure val NO_RETIREMENT: Retirement = { reason: "", intent: "" }
  pure def isRetirement(r: Retirement): bool = r.reason != ""

  type Operation = str
  pure val Create: Operation = "Create"
  pure val Start: Operation = "Start"
  pure val Process: Operation = "Process"
  pure val Stop: Operation = "Stop"
  pure val Dispose: Operation = "Dispose"

  // How a hook, or the operation around it, ends. `Cancelled` is an aborted
  // operation (`GraphError::Cancelled`).
  type Outcome = str
  pure val Ok: Outcome = "Ok"
  pure val FailsRetryable: Outcome = "Retryable"
  pure val FailsTerminal: Outcome = "Terminal"
  pure val Panics: Outcome = "Panic"
  pure val Cancelled: Outcome = "Cancelled"

  // Hooks (`Component` methods), the factory's construction and the
  // processing calls.
  type Hook = str
  pure val Construct: Hook = "construct"
  pure val Initialize: Hook = "initialize"
  pure val StartHook: Hook = "start"
  pure val Pause: Hook = "pause"
  pure val Resume: Hook = "resume"
  pure val StopHook: Hook = "stop"
  pure val DisposeHook: Hook = "dispose"
  pure val Processing_: Hook = "process"
  pure val NoHook: Hook = ""

  // The graph-owned instance of one generation (`Instance` and the
  // `InstanceSlot` flags), plus `activated`, a ghost: the start hook of the
  // current activation returned successfully.
  type Instance = {
    constructed: bool,
    initializationAttempted: bool,
    initialized: bool,
    attempted: bool,
    activated: bool,
    processingPaused: bool,
    processingReady: bool,
    disposalStarted: bool,
    disposed: bool,
    disposeAttempts: int,
    retirement: Retirement,
    confirmsReadiness: bool,
    damaged: bool,
  }

  // The component's entry in `Operations::active`. `hook` is the hook its
  // task is calling, or NoHook when the task finishes without calling one,
  // with result `result`. `quiescing`: a drain asked it to pause
  // (`Operations::quiescing`); `signal`: the request is not withdrawn.
  type Active = {
    busy: bool,
    op: Operation,
    gen: int,
    epoch: int,
    hook: Hook,
    result: Outcome,
    aborted: bool,
    quiescing: bool,
    signal: bool,
    resumeAfterQuiesce: bool,
    retirement: Retirement,
  }
  pure val IDLE: Active = {
    busy: false,
    op: "",
    gen: 0,
    epoch: 0,
    hook: NoHook,
    result: Ok,
    aborted: false,
    quiescing: false,
    signal: false,
    resumeAfterQuiesce: false,
    retirement: NO_RETIREMENT,
  }

  // A health report (`Command::Health` with a `HealthObservation`) and the
  // generation and operation epoch it was issued for.
  type Report = { gen: int, epoch: int, health: ComponentHealth }

  // ------------------------------------------------------------------
  // Monitors
  // ------------------------------------------------------------------

  // The hook the last step called, and the instance as the hook found it.
  type Call = {
    called: bool,
    hook: Hook,
    gen: int,
    before: Instance,
    lifecycle: ComponentLifecycle,
    retirement: Retirement,
  }

  type LifecycleTransition = { src: ComponentLifecycle, dst: ComponentLifecycle }
  type RealizationTransition = { src: RealizationState, dst: RealizationState }

  // The current generation's state, as a stale message could change it.
  type View = {
    generation: int,
    operation: int,
    realization: RealizationState,
    lifecycle: ComponentLifecycle,
    health: ComponentHealth,
    failure: Failure,
    started: bool,
    planeReady: bool,
    active: Active,
    stopPending: bool,
    deferred: bool,
  }
  // A stale message the last step delivered, and the state before it.
  type Stale = { delivered: bool, before: View, currentEpoch: bool }

  // A retry or a replacement the last step decided, or a stop deadline.
  type Event = { kind: str, prior: Failure, changed: bool }
  pure val NO_EVENT: Event = { kind: "", prior: NO_FAILURE, changed: false }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  type State = {
    // ObservedComponent of the current generation.
    generation: int,
    operation: int,
    realization: RealizationState,
    lifecycle: ComponentLifecycle,
    health: ComponentHealth,
    failure: Failure,
    started: bool,
    lifecycleRequested: bool,
    // The identity was removed, or the graph shut down.
    retired: bool,
    // Graph-owned instances by generation, and the control plane's readiness
    // of the current generation's attachment.
    instances: int -> Instance,
    planeReady: bool,
    // The controller's operations for this component.
    active: Active,
    stopPending: bool,
    retirementPending: Retirement,
    restartPending: bool,
    draining: bool,
    // `Graph::deferred_activation`: a user's stop holds the identity back
    // from starts that are not forced (a user's start releases it).
    deferred: bool,
    // In-flight health reports and the environment's budgets.
    reports: Set[Report],
    requests: int,
    messages: int,
    // Monitors: the user's last lifecycle request was a stop; and what the
    // last step called, published, delivered and decided.
    stopRequested: bool,
    lastCall: Call,
    transitions: List[LifecycleTransition],
    realizations: List[RealizationTransition],
    stale: Stale,
    event: Event,
  }

  var s: State

  // ------------------------------------------------------------------
  // Documented state diagrams (maintainers guide, "States"), with the rules
  // stated beside them: a failed operation or a damaged generation makes a
  // component Failed from any state, and a creation that cannot be launched
  // is CreationFailed from any state.
  // ------------------------------------------------------------------

  pure val DOCUMENTED_LIFECYCLE: Set[LifecycleTransition] = Set(
    { src: Stopped, dst: Starting },
    { src: Starting, dst: Running },
    { src: Starting, dst: Failed },
    { src: Running, dst: Quiescing },
    { src: Starting, dst: Quiescing },
    { src: Quiescing, dst: Quiesced },
    { src: Quiescing, dst: Running },
    { src: Starting, dst: Quiesced },
    { src: Running, dst: Quiesced },
    { src: Quiesced, dst: Running },
    { src: Quiesced, dst: Starting },
    { src: Starting, dst: Stopping },
    { src: Running, dst: Stopping },
    { src: Quiescing, dst: Stopping },
    { src: Quiesced, dst: Stopping },
    { src: Stopped, dst: Stopping },
    { src: Failed, dst: Stopping },
    { src: Failed, dst: Stopped },
    { src: Failed, dst: Starting },
    { src: Running, dst: Failed },
    { src: Quiescing, dst: Failed },
    { src: Stopped, dst: Failed },
    { src: Stopping, dst: Stopped },
    { src: Stopping, dst: Failed },
  ).union(Set(Stopped, Starting, Running, Quiescing, Quiesced, Stopping).map(l => { src: l, dst: Failed }))

  pure val DOCUMENTED_REALIZATION: Set[RealizationTransition] = Set(
    { src: Pending, dst: Creating },
    { src: Pending, dst: Created },
    { src: Pending, dst: Blocked },
    { src: Pending, dst: CreationFailed },
    { src: Creating, dst: Created },
    { src: Creating, dst: Blocked },
    { src: Creating, dst: CreationFailed },
    { src: Creating, dst: Pending },
    { src: Blocked, dst: Created },
    { src: Blocked, dst: Creating },
    { src: Blocked, dst: Pending },
    { src: CreationFailed, dst: Pending },
    { src: Created, dst: Creating },
    { src: Created, dst: Blocked },
    { src: Created, dst: Pending },
  ).union(Set(Pending, Creating, Created, Blocked).map(r => { src: r, dst: CreationFailed }))

  // ------------------------------------------------------------------
  // Helpers
  // ------------------------------------------------------------------

  pure val FRESH_INSTANCE: Instance = {
    constructed: false,
    initializationAttempted: false,
    initialized: false,
    attempted: false,
    activated: false,
    processingPaused: false,
    processingReady: true,
    disposalStarted: false,
    disposed: false,
    disposeAttempts: 0,
    retirement: NO_RETIREMENT,
    confirmsReadiness: false,
    damaged: false,
  }

  pure val NO_CALL: Call = {
    called: false,
    hook: NoHook,
    gen: 0,
    before: FRESH_INSTANCE,
    lifecycle: Stopped,
    retirement: NO_RETIREMENT,
  }

  // `Operation::phase`
  pure def phaseOf(op: Operation): FailurePhase =
    if (op == Create) Creation
    else if (op == Start) Activation
    else if (op == Process) Processing
    else if (op == Stop) StopPhase
    else RemovalPhase

  // `Operation::is_cleanup`
  pure def isCleanup(op: Operation): bool = op == Stop or op == Dispose

  pure def dispositionOf(o: Outcome): FailureDisposition = if (o == FailsRetryable) Retryable else Terminal

  // `ComponentFailure::cleared_by_stop`
  pure def clearedByStop(f: Failure): bool =
    f.recorded and not(f.damage) and (
      f.phase == Activation or f.phase == Processing or f.phase == StopPhase
      or (f.phase == Creation and f.disposition == Retryable)
    )

  pure def instance(st: State): Instance = st.instances.get(st.generation)

  pure def withInstance(st: State, i: Instance): State =
    st.with("instances", st.instances.set(st.generation, i))

  // Every `update` that changes the lifecycle publishes a transition.
  pure def withLifecycle(st: State, l: ComponentLifecycle): State =
    if (st.lifecycle == l) st
    else st.with("lifecycle", l).with("transitions", st.transitions.append({ src: st.lifecycle, dst: l }))

  pure def withRealization(st: State, r: RealizationState): State =
    if (st.realization == r) st
    else st.with("realization", r).with("realizations", st.realizations.append({ src: st.realization, dst: r }))

  // A hook call: the monitor keeps the instance as the hook found it.
  pure def callHook(st: State, hook: Hook, r: Retirement): State =
    st.with("lastCall", {
      called: true,
      hook: hook,
      gen: st.generation,
      before: instance(st),
      lifecycle: st.lifecycle,
      retirement: r,
    }).with("active", st.active.with("hook", hook))

  // The task finishes without calling a hook, with `r`.
  pure def finishWithout(st: State, r: Outcome): State =
    st.with("active", st.active.with("hook", NoHook).with("result", r))

  pure def view(st: State): View = {
    generation: st.generation,
    operation: st.operation,
    realization: st.realization,
    lifecycle: st.lifecycle,
    health: st.health,
    failure: st.failure,
    started: st.started,
    planeReady: st.planeReady,
    active: st.active,
    stopPending: st.stopPending,
    deferred: st.deferred,
  }

  pure val NOT_STALE: Stale = {
    delivered: false,
    before: {
      generation: 0,
      operation: 0,
      realization: Pending,
      lifecycle: Stopped,
      health: Unknown,
      failure: NO_FAILURE,
      started: false,
      planeReady: false,
      active: IDLE,
      stopPending: false,
      deferred: false,
    },
    currentEpoch: false,
  }

  // Clears the monitors that describe one step.
  pure def fresh(st: State): State =
    st.with("lastCall", NO_CALL)
      .with("transitions", List())
      .with("realizations", List())
      .with("stale", NOT_STALE)
      .with("event", NO_EVENT)

  // ------------------------------------------------------------------
  // Launching an operation (`Operations::launch_guarded`)
  // ------------------------------------------------------------------

  // The observation published before the task runs: a new operation epoch;
  // Creating for a Create; Starting for a Start; Stopping for a Stop or a
  // Dispose, unless a Dispose finds the component Stopped (`cleanup_only`).
  // A Start clears the attachment's readiness (`reset_ready`).
  pure def launch(st: State, op: Operation, r: Retirement): State = {
    val epoch = st.operation + 1
    val cleanupOnly = op == Dispose and st.lifecycle == Stopped
    val s1 = st.with("operation", epoch).with("active", IDLE
      .with("busy", true).with("op", op).with("gen", st.generation).with("epoch", epoch).with("retirement", r))
    val s2 = if (op == Start) s1.with("planeReady", false) else s1
    if (op == Create) withRealization(s2, Creating)
    else if (op == Process or cleanupOnly) s2
    else withLifecycle(s2, if (op == Start) Starting else Stopping)
  }

  // The Dispose task after its stop: dispose a constructed object that is
  // not yet disposed, with the reason and intent of its first attempt; a
  // retry that changes the intent is refused ("dispose retry changed its
  // state intent").
  pure def disposeStage(st: State): State = {
    val inst = instance(st)
    val requested = st.active.retirement
    val stored = if (isRetirement(inst.retirement)) inst.retirement else requested
    if (inst.constructed and not(inst.disposed)) {
      if (stored.intent != requested.intent) finishWithout(st, FailsTerminal)
      else {
        val called = callHook(st, DisposeHook, stored)
        withInstance(called, inst.with("retirement", stored).with("disposalStarted", true)
          .with("disposeAttempts", inst.disposeAttempts + 1))
      }
    } else finishWithout(st, Ok)
  }

  // The start of the task's body, up to its first hook call.
  pure def begin(st: State): State = {
    val a = st.active
    val inst = instance(st)
    if (not(isCleanup(a.op)) and inst.damaged) finishWithout(st, FailsTerminal)
    else if (a.op == Create) st.with("active", a.with("hook", Construct))
    else if (a.op == Start) {
      if (not(inst.initialized) or inst.disposalStarted)
        // "component is not initialized for activation"
        finishWithout(st, FailsTerminal)
      else if (inst.attempted and SETTLE_BEFORE_RESTART)
        // "unfinished activation must be stopped before reactivation"
        finishWithout(st, FailsTerminal)
      else withInstance(callHook(st, StartHook, NO_RETIREMENT), inst.with("attempted", true))
    }
    else if (a.op == Process) {
      if (inst.processingPaused) callHook(st, Resume, NO_RETIREMENT)
      else st.with("active", a.with("hook", Processing_))
    }
    // Stop and Dispose join the activation first, including a partial start
    // (`StopMode::Abort` for a damaged generation, `Drain` otherwise).
    else if (inst.attempted) callHook(st, StopHook, NO_RETIREMENT)
    else if (a.op == Stop) finishWithout(st, Ok)
    else disposeStage(st)
  }

  pure def launchBegin(st: State, op: Operation, r: Retirement): State = begin(launch(st, op, r))

  // ------------------------------------------------------------------
  // Completing an operation (`Operations::complete`, `fail_operation`)
  // ------------------------------------------------------------------

  // `fail_operation`: Failed, Unavailable, the failure (with the generation's
  // damage when it is quarantined: `preserve_failure`), readiness revoked.
  // A failed Dispose of a component whose creation failed keeps the
  // creation failure as its primary cause (`GraphError::Cleanup`).
  pure def failOperation(st: State, op: Operation, d: FailureDisposition): State = {
    val damaged = instance(st).damaged
    val priorTerminal = st.failure.recorded and st.failure.disposition == Terminal
    val d1 =
      if (op == Dispose and st.realization == CreationFailed) (if (d == Terminal or priorTerminal) Terminal else Retryable)
      else d
    val s1 = withLifecycle(st, Failed)
      .with("health", Unavailable)
      .with("failure", failure(phaseOf(op), if (damaged) Terminal else d1, damaged))
      .with("planeReady", false)
      .with("draining", false)
    if (isCleanup(op)) s1.with("stopPending", false) else s1
  }

  // `ObservedComponent::record_stopped`
  pure def recordStopped(st: State, l: ComponentLifecycle): State = {
    val damaged = st.failure.damage
    val clear = st.failure.recorded and not(damaged)
      and (st.failure.phase == StopPhase or (l == Stopped and clearedByStop(st.failure)))
    val s1 = withLifecycle(st, if (damaged) Failed else l)
    if (clear) s1.with("failure", NO_FAILURE) else s1
  }

  // A new generation is committed: its observation starts Pending and
  // Stopped, at operation epoch 0, with a fresh attachment that is not ready.
  pure def installGeneration(st: State): State =
    withRealization(st, Pending)
      .with("generation", st.generation + 1)
      .with("operation", 0)
      .with("lifecycle", Stopped)
      .with("health", Unknown)
      .with("failure", NO_FAILURE)
      .with("started", false)
      .with("lifecycleRequested", false)
      .with("planeReady", false)
      .with("stopPending", false)
      .with("retirementPending", NO_RETIREMENT)
      .with("restartPending", false)
      .with("draining", false)
      .with("stopRequested", false)

  // A quiesced member resumes processing without a start hook: Running when
  // it had started and did not pause its own work, Starting otherwise (its
  // Process resumes it, then the readiness promotion makes it Running).
  pure def resumeQuiesced(st: State): State = {
    val started = st.started and instance(st).processingReady
    val s1 = withLifecycle(st.with("started", started), if (started) Running else Starting)
    launchBegin(s1, Process, NO_RETIREMENT)
  }

  // The start decision of `begin_start` and `decide_start_members` for one
  // member with no producers, readiness requirement or binding dependency
  // (auto-start enabled). A start that is not forced leaves a deferred
  // member alone.
  pure def startDecision(st: State, force: bool): State = {
    val inst = instance(st)
    val requested = force or not(st.deferred)
    val s1 =
      if (requested and st.realization == Created and st.lifecycle == Stopped)
        st.with("started", false).with("failure", NO_FAILURE).with("lifecycleRequested", true)
      else st
    if (inst.damaged) s1                                      // StartFailed
    else if (s1.realization != Created) s1                    // NotCreated
    else if (not(requested)) s1                               // NotRequested
    else if (s1.lifecycle == Running) s1                      // AlreadyRunning
    else if (s1.lifecycle == Quiesced) resumeQuiesced(s1)     // AlreadyRunning
    else if (s1.active.busy) s1                               // Started (joined) or Blocked
    else if (SETTLE_BEFORE_RESTART and s1.lifecycle == Failed and inst.attempted) s1   // Blocked
    else launchBegin(s1, Start, NO_RETIREMENT)
  }

  // After a successful Stop or Dispose: a retirement commits (a replacement
  // installs the next generation; a removal or a shutdown retires the
  // identity); a retried activation restarts.
  pure def afterCleanup(st: State, r: Retirement): State = {
    val s1 = st.with("retirementPending", NO_RETIREMENT)
    if (not(isRetirement(r))) {
      if (s1.restartPending) startDecision(s1.with("restartPending", false), false) else s1
    }
    else if (r.reason == Replacement) installGeneration(s1)
    else if (r.reason == InitializationFailure) s1
    else s1.with("retired", true)
  }

  // `stop_instance`: a retirement that needs no operation completes at once;
  // otherwise the controller launches a Dispose that stops and disposes.
  pure def launchRetirement(st: State, r: Retirement): State = {
    val inst = instance(st)
    val needsDisposal = inst.constructed and not(inst.disposed)
    if (not(inst.attempted) and r.intent == Preserve and not(needsDisposal)) afterCleanup(st, r)
    else launchBegin(st, Dispose, r)
  }

  // `advance_stop` and the reconciliation's next step, once the component
  // has no operation in flight.
  pure def settle(st: State): State =
    if (st.active.busy) st
    else if (st.stopPending) launchBegin(st, Stop, NO_RETIREMENT)
    else if (isRetirement(st.retirementPending)) launchRetirement(st, st.retirementPending)
    else st

  pure def completeCreate(st: State, r: Outcome, bound: bool): State =
    if (r == Ok) withRealization(st, if (bound) Created else Blocked).with("failure", NO_FAILURE)
    else {
      val inst = instance(st)
      val s1 = withRealization(st, CreationFailed)
        .with("health", Unavailable)
        .with("failure", failure(Creation, dispositionOf(r), inst.damaged))
      // `retire_failed_creation`: a constructed object whose creation failed
      // is disposed at once, preserving its state.
      if (inst.constructed and not(inst.disposed))
        launchBegin(s1, Dispose, { reason: InitializationFailure, intent: Preserve })
      else s1
    }

  pure def completeStart(st: State, r: Outcome): State =
    if (r == Ok) {
      val inst = instance(st)
      val automaticallyReady = not(inst.confirmsReadiness) and inst.processingReady
      val s1 = withLifecycle(st, if (automaticallyReady) Running else Starting)
        .with("lifecycleRequested", true)
        .with("health", Unknown)
        .with("failure", NO_FAILURE)
        .with("started", automaticallyReady)
        // `ComponentControl::ready` for a component that needs no confirmation.
        .with("planeReady", automaticallyReady)
      // A drain that selects the member keeps it paused.
      if (st.draining) withLifecycle(s1, Quiesced).with("draining", false)
      else launchBegin(s1, Process, NO_RETIREMENT)
    }
    else failOperation(st, Start, dispositionOf(r))

  pure def completeProcess(st: State, a: Active, r: Outcome): State = {
    // A Process that ends while its component is Starting finds it ready,
    // or fails the startup (`GraphError::StartupIncomplete`, retryable).
    val starting = st.lifecycle == Starting
    val s1 = if (starting and st.planeReady) withLifecycle(st.with("started", true), Running) else st
    val r1 = if (starting and not(st.planeReady) and r == Ok) FailsRetryable else r
    if (r1 == Ok) {
      // Processing ends successfully only at a quiescing boundary here.
      val s2 = withLifecycle(s1, Quiesced).with("draining", false)
      if (a.resumeAfterQuiesce) resumeQuiesced(s2) else s2
    }
    else failOperation(s1, Process, dispositionOf(r1))
  }

  pure def completeCleanup(st: State, a: Active, r: Outcome): State =
    if (r == Ok) {
      val damaged = instance(st).damaged
      // A successful Dispose clears its own earlier Removal failure, unless
      // the creation failed or the generation is damaged.
      val clearsRemoval = a.op == Dispose and st.realization != CreationFailed
        and st.failure.recorded and st.failure.phase == RemovalPhase and not(st.failure.damage)
      val s1 = st.with("planeReady", false).with("failure", if (clearsRemoval) NO_FAILURE else st.failure)
      val keepCreationFailure = a.op == Dispose and s1.realization == CreationFailed
      val s2 = recordStopped(s1, Stopped)
      val s3 = if (keepCreationFailure) s2.with("failure", s1.failure) else s2
      afterCleanup(s3.with("health", if (damaged) Unavailable else Unknown).with("stopPending", false), a.retirement)
    }
    else failOperation(st, a.op, dispositionOf(r)).with("retirementPending", NO_RETIREMENT).with("restartPending", false)

  // The `stop_after_abort` path: a non-cancelled error is recorded, a
  // damaged generation is Failed, and an aborted creation is CreationFailed
  // and Stopped. Nothing else is published; the pending stop follows.
  pure def completeAborted(st: State, a: Active, r: Outcome): State = {
    val damaged = instance(st).damaged
    val errorFailure =
      if (r == FailsRetryable or r == FailsTerminal) failure(phaseOf(a.op), if (damaged) Terminal else dispositionOf(r), damaged)
      else st.failure
    val withDamage =
      if (damaged and not(errorFailure.damage)) failure(phaseOf(a.op), Terminal, true) else errorFailure
    val s1 = st.with("failure", withDamage)
    val s2 = if (damaged) withLifecycle(s1, Failed).with("health", Unavailable) else s1
    if (a.op != Create) s2
    else if (damaged) withRealization(s2, CreationFailed)
    else withLifecycle(withRealization(s2, CreationFailed).with("failure", failure(Creation, Retryable, false)), Stopped)
  }

  // `Operations::complete` for the active operation's result `r`; the
  // completion carries the operation's own generation and epoch, so it finds
  // its operation active. `bound`: a successful creation's required
  // connections are bound.
  pure def complete(st: State, r: Outcome, bound: bool): State = {
    val a = st.active
    val s0 = st.with("active", IDLE)
    // A non-cleanup operation of a damaged generation reports the damage.
    val r1 = if (not(isCleanup(a.op)) and r == Ok and instance(s0).damaged) FailsTerminal else r
    val done =
      if (a.aborted) completeAborted(s0, a, r)
      else if (a.op == Create) completeCreate(s0, r1, bound)
      else if (a.op == Start) completeStart(s0, r1)
      else if (a.op == Process) completeProcess(s0, a, r1)
      else completeCleanup(s0, a, r1)
    settle(done)
  }

  // The hook in flight returns `o`. A panic quarantines the generation
  // (`InstanceSlot::quarantine`) and fails the operation terminally.
  // `flag`: for the construction, the object requires readiness
  // confirmation; for the initialization, its connections are bound.
  pure def returned(st: State, o: Outcome, flag: bool): State = {
    val hook = st.active.hook
    val i0 = instance(st)
    val inst = if (o == Panics) i0.with("damaged", true) else i0
    val s0 = withInstance(st, inst)
    val r = if (o == Panics) FailsTerminal else o
    if (r != Ok) complete(s0, r, true)
    else if (hook == Construct) {
      // The factory built the object; `initialize` runs once on it.
      val built = inst.with("constructed", true).with("confirmsReadiness", flag)
      withInstance(callHook(withInstance(s0, built), Initialize, NO_RETIREMENT), built.with("initializationAttempted", true))
    }
    else if (hook == Initialize) complete(withInstance(s0, inst.with("initialized", true)), Ok, flag)
    else if (hook == StartHook) complete(withInstance(s0, inst.with("activated", true)), Ok, true)
    else if (hook == Resume) {
      val resumed = withInstance(s0, inst.with("processingPaused", false).with("processingReady", true))
      resumed.with("active", resumed.active.with("hook", Processing_))
    }
    else if (hook == StopHook) {
      val stopped = withInstance(s0, inst.with("attempted", false).with("activated", false)
        .with("processingPaused", false).with("processingReady", true))
      if (st.active.op == Stop) complete(stopped, Ok, true) else disposeStage(stopped)
    }
    else if (hook == DisposeHook) complete(withInstance(s0, inst.with("disposed", true).with("initialized", false)), Ok, true)
    // A completed pause ends the Process at its boundary.
    else complete(s0, Ok, true)
  }

  // The operation's deadline expires while its hook is in flight. An expired
  // construction is a retryable creation failure; an interrupted
  // initialization, start, resume or pause is `ComponentInterrupted`, which
  // quarantines the generation; an expired Stop or Dispose is
  // `GraphError::StopTimeout`, which is retryable. The hook's future is
  // dropped: an interrupted wait is not completed cleanup.
  pure def deadline(st: State): State = {
    val hook = st.active.hook
    if (hook == Construct) complete(st, FailsRetryable, true)
    else if (hook == StopHook or hook == DisposeHook)
      complete(st, FailsRetryable, true).with("event", NO_EVENT.with("kind", "StopTimedOut"))
    else complete(withInstance(st, instance(st).with("damaged", true)), FailsTerminal, true)
  }

  // ------------------------------------------------------------------
  // Requests (`begin_stop_reply`, `begin_drain`, reconciliation)
  // ------------------------------------------------------------------

  // `begin_stop_reply` for this member: revoke readiness; abort a
  // non-cleanup operation in flight and stop after it; stop an attempted
  // activation; otherwise acknowledge a failure that a stop clears.
  pure def beginStop(st: State): State = {
    val s1 = st.with("lifecycleRequested", true).with("planeReady", false).with("draining", false)
    if (s1.active.busy) {
      val aborted = if (isCleanup(s1.active.op)) s1.active else s1.active.with("aborted", true)
      s1.with("active", aborted).with("stopPending", true)
    }
    else if (instance(s1).attempted) settle(s1.with("stopPending", true))
    else {
      val s2 = if (clearedByStop(s1.failure)) recordStopped(s1, Stopped) else s1
      if (s2.restartPending) startDecision(s2.with("restartPending", false), false) else s2
    }
  }

  // A retirement of the current generation: an erasing one of a quarantined
  // generation is refused before any hook (`stop_instance`); otherwise
  // processing in flight is aborted and the controller disposes the object.
  pure def beginRetirement(st: State, r: Retirement): State =
    if (r.intent == Erase and instance(st).damaged) st.with("failure", failure(StopPhase, Terminal, true))
    else {
      val s1 = st.with("retirementPending", r).with("draining", false)
      if (s1.active.busy) s1.with("active", s1.active.with("aborted", true)) else settle(s1)
    }

  // ------------------------------------------------------------------
  // Initial state
  // ------------------------------------------------------------------

  pure val GENERATIONS = 1.to(MAX_GENERATIONS)

  action init = s' = {
    generation: 1,
    operation: 0,
    realization: Pending,
    lifecycle: Stopped,
    health: Unknown,
    failure: NO_FAILURE,
    started: false,
    lifecycleRequested: false,
    retired: false,
    instances: GENERATIONS.mapBy(_ => FRESH_INSTANCE),
    planeReady: false,
    active: IDLE,
    stopPending: false,
    retirementPending: NO_RETIREMENT,
    restartPending: false,
    draining: false,
    deferred: false,
    reports: Set(),
    requests: 0,
    messages: 0,
    stopRequested: false,
    lastCall: NO_CALL,
    transitions: List(),
    realizations: List(),
    stale: NOT_STALE,
    event: NO_EVENT,
  }

  // ------------------------------------------------------------------
  // Controller steps
  // ------------------------------------------------------------------

  // Deployment or a committed replacement creates the declared generation;
  // `defer_creation` publishes Blocked while a creation dependency is
  // unavailable.
  action advanceCreate = all {
    not(s.retired),
    s.realization == Pending,
    not(s.active.busy),
    nondet unavailable = Set(true, false).oneOf()
    s' = if (unavailable) withRealization(fresh(s), Blocked) else launchBegin(fresh(s), Create, NO_RETIREMENT),
  }

  // A task that calls no hook finishes.
  action taskFinishes = all {
    s.active.busy,
    s.active.hook == NoHook,
    s' = complete(fresh(s), s.active.result, true),
  }

  // An aborted operation's task resolves as cancelled.
  action abortCompletes = all {
    s.active.busy,
    s.active.aborted,
    s' = complete(fresh(s), Cancelled, true),
  }

  pure val TIMED_HOOKS: Set[Hook] = Set(Construct, Initialize, StartHook, Resume, Pause, StopHook, DisposeHook)

  // The deadline of the hook in flight expires (construction, activation or
  // cleanup budget). Processing has no deadline.
  action deadlineExpires = all {
    s.active.busy,
    not(s.active.aborted),
    TIMED_HOOKS.contains(s.active.hook),
    s' = deadline(fresh(s)),
  }

  // `advance_additions`: a Starting (or resumed) member whose processing is
  // ready, and whose readiness is confirmed when it needs confirmation,
  // becomes Running.
  val promoteReadyEnabled = and {
    s.active.busy,
    s.active.op == Process,
    not(s.started),
    not(s.failure.recorded),
    s.lifecycle == Starting or s.lifecycle == Running,
    instance(s).processingReady,
    not(instance(s).confirmsReadiness) or s.planeReady,
  }

  action promoteReady = all {
    promoteReadyEnabled,
    s' = withLifecycle(fresh(s).with("started", true), Running),
  }

  action controller = any {
    advanceCreate,
    taskFinishes,
    abortCompletes,
    deadlineExpires,
    promoteReady,
  }

  // ------------------------------------------------------------------
  // Component (environment) steps
  // ------------------------------------------------------------------

  // The hook in flight returns. A hook may also hang: then no step returns
  // and only the deadline or an abort ends the operation.
  action hookReturns = all {
    s.active.busy,
    TIMED_HOOKS.contains(s.active.hook),
    nondet o = Set(Ok, FailsRetryable, FailsTerminal, Panics).oneOf()
    nondet flag = Set(true, false).oneOf()
    s' = returned(fresh(s), o, flag),
  }

  val processing = s.active.busy and s.active.op == Process and s.active.hook == Processing_ and not(s.active.aborted)

  // A processing call (`next`, `transform`, `handle`, `run`).
  action processingCall = all {
    processing,
    s' = callHook(fresh(s), Processing_, NO_RETIREMENT),
  }

  // Processing fails (a returned error, or a failed owned worker).
  action processingFails = all {
    processing,
    nondet o = Set(FailsRetryable, FailsTerminal, Panics).oneOf()
    s' = returned(fresh(s), o, true),
  }

  // The processing loop reaches a boundary after a quiesce drain asked it
  // to: the component pauses its own work with its `pause` hook.
  action boundaryReached = all {
    processing,
    s.active.quiescing,
    s.active.signal,
    s' = withInstance(callHook(fresh(s), Pause, NO_RETIREMENT),
      instance(s).with("processingPaused", true).with("processingReady", false)),
  }

  // The component confirms readiness (`ComponentControl::ready`) during its
  // activation.
  action confirmReady = all {
    s.active.busy,
    s.active.op == Start or s.active.op == Process,
    not(s.active.aborted),
    instance(s).confirmsReadiness,
    not(s.planeReady),
    s' = fresh(s).with("planeReady", true),
  }

  // A slow readiness callback (`ComponentControl::ready`) of a replaced
  // generation, or a start through its `ComponentHandle`: the control plane
  // accepts readiness only from the current attachment's generation, and
  // `HandleRequest::validate` refuses another generation's handle
  // (`StaleGeneration`).
  action staleCallback = all {
    s.messages < MAX_MESSAGES,
    s.generation > 1,
    nondet g = 1.to(s.generation - 1).oneOf()
    nondet handleStart = Set(true, false).oneOf()
    val accepted = g == s.generation
    val s1 = fresh(s).with("messages", s.messages + 1)
    val s2 =
      if (not(accepted)) s1
      else if (handleStart) startDecision(s1.with("deferred", false), true)
      else s1.with("planeReady", true)
    s' = s2.with("stale", { delivered: true, before: view(s), currentEpoch: false }),
  }

  // The component reports its health for its current operation.
  action reportHealth = all {
    s.messages < MAX_MESSAGES,
    s.active.busy,
    nondet h = Set(Healthy, Degraded).oneOf()
    s' = fresh(s).with("messages", s.messages + 1)
      .with("reports", s.reports.union(Set({ gen: s.generation, epoch: s.operation, health: h }))),
  }

  // The controller handles a health report (`Command::Health`): it applies
  // only to the generation and operation epoch it was issued for. A report
  // is stale when it was issued for an earlier generation, or for an earlier
  // operation of the current one.
  action deliverReport = all {
    s.reports != Set(),
    nondet m = s.reports.oneOf()
    val accepted = m.gen == s.generation and m.epoch == s.operation
    val stale = m.gen < s.generation or (m.gen == s.generation and m.epoch < s.operation)
    val s1 = fresh(s).with("reports", s.reports.exclude(Set(m)))
    val s2 = if (accepted) s1.with("health", m.health) else s1
    s' = if (stale) s2.with("stale", { delivered: true, before: view(s1), currentEpoch: m.epoch == s.operation }) else s2,
  }

  // A running reaction retries a failed delivery in place: Running and
  // Degraded, with the retryable Processing failure as its last error; it
  // recovers.
  action deliveryRetries = all {
    s.messages < MAX_MESSAGES,
    processing,
    s.lifecycle == Running,
    not(s.failure.recorded),
    s' = fresh(s).with("messages", s.messages + 1).with("health", Degraded)
      .with("failure", failure(Processing, Retryable, false)),
  }

  action deliveryRecovers = all {
    processing,
    s.failure == failure(Processing, Retryable, false),
    s' = fresh(s).with("health", Healthy).with("failure", NO_FAILURE),
  }

  // A creation dependency becomes available: the deferred creation runs.
  action dependencyArrives = all {
    not(s.retired),
    s.realization == Blocked,
    not(instance(s).constructed),
    not(s.active.busy),
    s' = launchBegin(fresh(s), Create, NO_RETIREMENT),
  }

  // The required connections of a built, Blocked component are bound.
  action bindingsComplete = all {
    not(s.retired),
    s.realization == Blocked,
    instance(s).constructed,
    s' = withRealization(fresh(s), Created),
  }

  action component = any {
    hookReturns,
    processingCall,
    processingFails,
    boundaryReached,
    confirmReady,
    staleCallback,
    reportHealth,
    deliverReport,
    deliveryRetries,
    deliveryRecovers,
    dependencyArrives,
    bindingsComplete,
  }

  // ------------------------------------------------------------------
  // Requests of users and reconciliation
  // ------------------------------------------------------------------

  val mayRequest = and {
    not(s.retired),
    s.requests < MAX_REQUESTS,
    not(s.stopPending),
    not(isRetirement(s.retirementPending)),
    not(s.restartPending),
  }

  // A user's start of the current generation (`Command::Start`, or a
  // handle's): it releases the deferral and starts with force.
  action requestStart = all {
    mayRequest,
    not(s.draining),
    s' = startDecision(fresh(s).with("deferred", false), true)
      .with("requests", s.requests + 1).with("stopRequested", false),
  }

  // A user's stop (`Command::Stop`, or a handle's) defers the identity's
  // activation.
  action requestStop = all {
    mayRequest,
    s' = beginStop(fresh(s).with("deferred", true)).with("requests", s.requests + 1).with("stopRequested", true),
  }

  // A quiesce drain (`DrainReply::Quiesce`): processing pauses at its next
  // boundary with the `pause` hook; a starting member is kept paused.
  action requestPause = all {
    mayRequest,
    not(s.draining),
    s.active.busy,
    not(s.active.aborted),
    s.active.op == Start or (s.active.op == Process and s.active.hook == Processing_ and not(s.active.signal)),
    s' = {
      val s1 = fresh(s).with("requests", s.requests + 1).with("draining", true)
      if (s.active.op == Start) s1
      else withLifecycle(s1.with("active", s.active.with("quiescing", true).with("signal", true)
        .with("resumeAfterQuiesce", false)), Quiescing)
    },
  }

  // The drain fails or is superseded (`fail_drain`, `resume_quiescing`):
  // the pause request is withdrawn and processing continues; the lifecycle
  // is published Running again.
  action withdrawPause = all {
    mayRequest,
    s.draining,
    s.active.busy,
    not(s.active.aborted),
    s' = {
      val s1 = fresh(s).with("requests", s.requests + 1).with("draining", false)
      if (s.active.op == Process and s.active.signal) {
        val s2 = s1.with("active", s.active.with("signal", false).with("resumeAfterQuiesce", true))
        if (s.failure.recorded) s2 else withLifecycle(s2, Running)
      }
      else s1
    },
  }

  // Reconciliation retries a component (`retried_by_reconciliation`, the
  // `Retry` mutation): a terminal failure is refused; a retryable
  // activation or stop failure restarts the generation; any other
  // retryable failure, or a creation failure a stop acknowledged, is
  // retried by a replacement that preserves state.
  action requestRetry = all {
    mayRequest,
    s.failure.recorded or s.realization == CreationFailed,
    not(s.active.busy),
    s' = {
      val s1 = fresh(s).with("requests", s.requests + 1)
      val f = s.failure
      val retried = NO_EVENT.with("kind", "Retried").with("prior", f)
      if (f.recorded and f.disposition == Terminal) s1.with("event", NO_EVENT.with("kind", "RetryRefused").with("prior", f))
      else if (f.recorded and f.phase == Processing and s.lifecycle == Running) s1
      else if (f.recorded and (f.phase == Activation or f.phase == StopPhase))
        beginStop(s1.with("restartPending", true)).with("event", retried)
      else if (s.generation < MAX_GENERATIONS)
        beginRetirement(s1, { reason: Replacement, intent: Preserve }).with("event", retried)
      else s1
    },
  }

  // A replacement with a changed or an unchanged specification; Erase is a
  // reset. An unchanged specification does not replace a terminal creation
  // failure ("terminal creation failure requires a changed specification").
  action requestReplace = all {
    mayRequest,
    s.generation < MAX_GENERATIONS,
    not(s.active.busy) or (s.active.op == Process and not(s.active.aborted)),
    nondet changed = Set(true, false).oneOf()
    nondet intent = Set(Preserve, Erase).oneOf()
    val terminalCreation = s.failure.recorded and s.failure.phase == Creation and s.failure.disposition == Terminal
    val s1 = fresh(s).with("requests", s.requests + 1)
    s' =
      if (terminalCreation and not(changed)) s1
      else beginRetirement(s1, { reason: Replacement, intent: intent })
        .with("event", { kind: "Replaced", prior: s.failure, changed: changed }),
  }

  action requestRemove = all {
    mayRequest,
    not(s.active.busy) or (s.active.op == Process and not(s.active.aborted)),
    nondet intent = Set(Preserve, Erase).oneOf()
    s' = beginRetirement(fresh(s).with("requests", s.requests + 1), { reason: Removal, intent: intent }),
  }

  action requestShutdown = all {
    mayRequest,
    not(s.active.busy) or (s.active.op == Process and not(s.active.aborted)),
    s' = beginRetirement(fresh(s).with("requests", s.requests + 1), { reason: Shutdown, intent: Preserve }),
  }

  action requests = any {
    requestStart,
    requestStop,
    requestPause,
    withdrawPause,
    requestRetry,
    requestReplace,
    requestRemove,
    requestShutdown,
  }

  action step = any {
    controller,
    component,
    requests,
  }

  // ------------------------------------------------------------------
  // Hook protocol (contract.rs, hooks.rs; guide "Six lifecycle hooks")
  // ------------------------------------------------------------------

  val call = s.lastCall

  // `initialize`: "Initialize this object once after mandatory bindings,
  // before its first start"; a failed initialization "is never retried on
  // that object".
  val initializeOncePerObject =
    call.hook == Initialize implies (not(call.before.initializationAttempted) and not(call.before.disposalStarted))

  val startOnlyAfterInitialize =
    call.hook == StartHook implies (call.before.initialized and not(call.before.disposalStarted))

  // `start`: "A failed or cancelled start is settled by stop": no start hook
  // runs on an activation that a failed or cancelled start left attempted.
  val failedStartSettledByStop = call.hook == StartHook implies not(call.before.attempted)

  // Processing calls, `pause` and `resume` run only inside an activation
  // whose start hook succeeded ("Call processing methods only after
  // successful start; drain/cancel processing before stop").
  val processingOnlyInActivation =
    Set(Processing_, Pause, Resume).contains(call.hook) implies and {
      call.before.attempted,
      call.before.activated,
      Set(Starting, Running, Quiescing).contains(call.lifecycle),
    }

  // `resume`: "Resume a completed pause".
  val resumeOnlyAfterPause = call.hook == Resume implies call.before.processingPaused

  // `dispose`: "Once, at final retirement, after activation cleanup".
  val disposeAfterActivationCleanup = call.hook == DisposeHook implies not(call.before.attempted)

  // "Success is final": no hook runs on an object after its successful
  // dispose.
  val disposeIsFinal = call.called implies not(call.before.disposed)

  // "Failure retains this object for a retry with the same reason and
  // intent."
  val disposeRetryKeepsReasonAndIntent =
    (call.hook == DisposeHook and call.before.disposeAttempts > 0) implies call.retirement == call.before.retirement

  // "shutdown and initialization failure never erase" (`DisposeReason::validate`).
  val disposeErasesOnlyOnRemovalOrReplacement =
    (call.hook == DisposeHook and call.retirement.intent == Erase)
      implies Set(Removal, Replacement).contains(call.retirement.reason)

  // `initialize`: "A failure or cancellation retires the object with
  // DisposeReason::InitializationFailure": the first dispose of an object
  // whose initialization did not complete names that reason.
  val failedInitializationRetiredAsSuch =
    (call.hook == DisposeHook and call.before.initializationAttempted and not(call.before.initialized)
      and call.before.disposeAttempts == 0)
      implies call.retirement.reason == InitializationFailure

  // A panic or an interruption quarantines a generation: the graph "refuses
  // to restart the same generation and requires reconstruction".
  val quarantinedGenerationNeverRestarted =
    Set(StartHook, Resume, Processing_).contains(call.hook) implies not(call.before.damaged)

  // Witnesses: the model reaches each situation these deny.
  val witnessNoStartSettledByStop =
    not(call.hook == StopHook and call.before.attempted and not(call.before.activated))
  val witnessNoEraseRetried =
    not(call.hook == DisposeHook and call.retirement.intent == Erase and call.before.disposeAttempts > 0)
  val witnessNoDisposeAfterFailedInitialization =
    not(call.hook == DisposeHook and call.retirement.reason == InitializationFailure)
  val witnessNoResume = call.hook != Resume
  val witnessNoProcessingWhileQuiescing = not(call.hook == Processing_ and call.lifecycle == Quiescing)
  // A component that confirms readiness, or resumes after pausing its own
  // work, processes while it is still published Starting.
  val witnessNoProcessingWhileStarting = not(call.hook == Processing_ and call.lifecycle == Starting)
  val witnessNoDisposeOfQuarantinedGeneration = not(call.hook == DisposeHook and call.before.damaged)
  // A start that hangs past its activation deadline, or panics, quarantines
  // its generation.
  val witnessNoQuarantinedActivation = not(s.failure.damage and s.failure.phase == Activation)

  // ------------------------------------------------------------------
  // Fencing (guide "Stale work cannot act on a replacement")
  // ------------------------------------------------------------------

  // A report, callback or command issued for an earlier generation or
  // operation epoch leaves the current generation's state unchanged.
  val staleWorkCannotAct = s.stale.delivered implies s.stale.before == view(s)

  // Generations only grow, and operation epochs only grow within a
  // generation: no report is issued for a generation or an operation that
  // has not begun.
  val reportIdentitiesNeverAhead = s.reports.forall(m =>
    m.gen < s.generation or (m.gen == s.generation and m.epoch <= s.operation))

  val witnessNoStaleDelivery = not(s.stale.delivered)
  // Epochs restart at each generation, so a report of a replaced generation
  // can carry the current epoch: the fence needs the generation too.
  val witnessNoStaleReportWithCurrentEpoch = not(s.stale.delivered and s.stale.currentEpoch)

  // ------------------------------------------------------------------
  // State diagrams (guide "States")
  // ------------------------------------------------------------------

  val documentedLifecycleTransitions =
    s.transitions.foldl(true, (ok, t) => ok and DOCUMENTED_LIFECYCLE.contains(t))
  val documentedRealizationTransitions =
    s.realizations.foldl(true, (ok, t) => ok and DOCUMENTED_REALIZATION.contains(t))

  pure def publishes(st: State, src: ComponentLifecycle, dst: ComponentLifecycle): bool =
    st.transitions.foldl(false, (found, t) => found or (t.src == src and t.dst == dst))

  // Witnesses: the model makes each transition that only the controller's
  // less direct paths publish (a withdrawn or early pause, a start held by a
  // drain, a resume before readiness, a stop after an aborted creation, a
  // failure while stopped, and a start or stop of a failed component).
  val witnessNoWithdrawnPause = not(publishes(s, Quiescing, Running))
  val witnessNoPauseWhileStarting = not(publishes(s, Starting, Quiescing))
  val witnessNoRunningToQuiesced = not(publishes(s, Running, Quiesced))
  val witnessNoStartingToQuiesced = not(publishes(s, Starting, Quiesced))
  val witnessNoQuiescedToStarting = not(publishes(s, Quiesced, Starting))
  val witnessNoStoppedToStopping = not(publishes(s, Stopped, Stopping))
  val witnessNoStoppedToFailed = not(publishes(s, Stopped, Failed))
  val witnessNoFailedToStarting = not(publishes(s, Failed, Starting))
  val witnessNoFailedToStopped = not(publishes(s, Failed, Stopped))
  val witnessNoBlockedToCreating =
    not(s.realizations.foldl(false, (found, t) => found or (t.src == Blocked and t.dst == Creating)))

  // ------------------------------------------------------------------
  // Retry rules (guide "States", "Returned failures belong to nodes")
  // ------------------------------------------------------------------

  // "Only a retryable failure may be retried."
  val onlyRetryableFailuresRetried =
    s.event.kind == "Retried" implies (not(s.event.prior.recorded) or s.event.prior.disposition == Retryable)

  // "a terminal one needs a changed specification or removal": a terminal
  // creation failure is replaced only by a changed specification.
  val terminalCreationFailureNeedsChangedSpecification =
    (s.event.kind == "Replaced" and s.event.prior.recorded and s.event.prior.phase == Creation
      and s.event.prior.disposition == Terminal) implies s.event.changed

  val witnessNoReplacementOfTerminalCreationFailure =
    not(s.event.kind == "Replaced" and s.event.prior.recorded and s.event.prior.phase == Creation
      and s.event.prior.disposition == Terminal)
  val witnessNoRetry = s.event.kind != "Retried"
  val witnessNoRetryRefused = s.event.kind != "RetryRefused"

  // ------------------------------------------------------------------
  // Progress
  // ------------------------------------------------------------------

  // Nothing more can happen without a new request: no controller step is
  // enabled and no hook is in flight, except the processing of a running
  // activation.
  val quiescent = and {
    not(s.active.busy) or (s.active.op == Process and s.active.hook == Processing_
      and not(s.active.aborted) and not(s.active.signal)),
    s.retired or s.realization != Pending,
    s.realization != Creating,
    not(promoteReadyEnabled),
  }

  // A requested stop ends Stopped, or Failed with its cause (a failed or
  // timed-out stop, or a quarantined generation), once nothing more can
  // happen.
  val stopSettles =
    (quiescent and s.stopRequested and not(s.retired))
      implies (s.lifecycle == Stopped or (s.lifecycle == Failed and s.failure.recorded))

  val witnessNoSettledStop = not(quiescent and s.stopRequested and s.lifecycle == Stopped)
  val witnessNoStopTimeout = s.event.kind != "StopTimedOut"

  // With a fair controller (deadlines expire, aborts resolve), a requested
  // stop is eventually settled, even when hooks hang.
  temporal stopEventuallySettles =
    weakFair(controller, s) implies always(
      s.stopRequested implies eventually(
        not(s.stopRequested) or s.retired
          or (not(s.active.busy) and (s.lifecycle == Stopped or s.lifecycle == Failed))
      )
    )

  // ------------------------------------------------------------------
  // ComponentStatus (`observed_status`, runtime/events.rs)
  // ------------------------------------------------------------------

  pure def statusOf(st: State, initial: str): str = {
    val retrying = st.failure.recorded and st.failure.phase == Processing and st.failure.disposition == Retryable
      and Set(Running, Quiescing, Quiesced).contains(st.lifecycle)
    if ((st.failure.recorded and not(retrying)) or st.lifecycle == Failed) "Error"
    else if (st.lifecycle == Starting) "Starting"
    else if (st.lifecycle == Stopping) "Stopping"
    else if (not(st.lifecycleRequested)) initial
    else if (st.realization == CreationFailed) "Stopped"
    else if (st.realization != Created) initial
    else if (st.lifecycle == Stopped) "Stopped"
    else if (st.lifecycle == Running) "Running"
    else "Reconfiguring"
  }

  // Running is reported only for an activation whose start hook succeeded.
  val runningStatusHasStartedActivation = statusOf(s, "Added") == "Running" implies instance(s).activated
  // Stopped is reported only when no activation is left to stop.
  val stoppedStatusHasNoActivation = statusOf(s, "Added") == "Stopped" implies not(instance(s).attempted)

  val witnessNoRetryingRunning = not(statusOf(s, "Added") == "Running" and s.failure.recorded)
  val witnessNoStoppedStatus = statusOf(s, "Added") != "Stopped"
}

// ---------------------------------------------------------------------
// Instances
// ---------------------------------------------------------------------

// Current behaviour: one generation, three requests.
// check: component_lifecycle_current invariant initializeOncePerObject holds
// check: component_lifecycle_current invariant startOnlyAfterInitialize holds
// check: component_lifecycle_current invariant failedStartSettledByStop holds
// check: component_lifecycle_current invariant processingOnlyInActivation holds
// check: component_lifecycle_current invariant resumeOnlyAfterPause holds
// check: component_lifecycle_current invariant disposeAfterActivationCleanup holds
// check: component_lifecycle_current invariant disposeIsFinal holds
// check: component_lifecycle_current invariant disposeRetryKeepsReasonAndIntent holds
// check: component_lifecycle_current invariant disposeErasesOnlyOnRemovalOrReplacement holds
// check: component_lifecycle_current invariant failedInitializationRetiredAsSuch violated -- CW-200: a stop that aborts a creation leaves the object whose initialize it cancelled undisposed; a later removal, replacement or shutdown disposes it with its own reason, and may ask it to erase
// check: component_lifecycle_current invariant quarantinedGenerationNeverRestarted holds
// check: component_lifecycle_current invariant witnessNoStartSettledByStop violated -- witness
// check: component_lifecycle_current invariant witnessNoEraseRetried violated -- witness
// check: component_lifecycle_current invariant witnessNoDisposeAfterFailedInitialization violated -- witness
// check: component_lifecycle_current invariant witnessNoResume violated -- witness
// check: component_lifecycle_current invariant witnessNoProcessingWhileQuiescing violated -- witness
// check: component_lifecycle_current invariant witnessNoProcessingWhileStarting violated -- witness
// check: component_lifecycle_current invariant witnessNoDisposeOfQuarantinedGeneration violated -- witness
// check: component_lifecycle_current invariant witnessNoQuarantinedActivation violated -- witness
// check: component_lifecycle_current invariant documentedLifecycleTransitions holds
// check: component_lifecycle_current invariant documentedRealizationTransitions holds
// check: component_lifecycle_current invariant witnessNoWithdrawnPause violated -- witness
// check: component_lifecycle_current invariant witnessNoPauseWhileStarting violated -- witness
// check: component_lifecycle_current invariant witnessNoRunningToQuiesced violated -- witness
// check: component_lifecycle_current invariant witnessNoStartingToQuiesced violated -- witness
// check: component_lifecycle_current invariant witnessNoQuiescedToStarting violated -- witness
// check: component_lifecycle_current invariant witnessNoStoppedToStopping violated -- witness
// check: component_lifecycle_current invariant witnessNoStoppedToFailed violated -- witness
// check: component_lifecycle_current invariant witnessNoFailedToStarting violated -- witness
// check: component_lifecycle_current invariant witnessNoFailedToStopped violated -- witness
// check: component_lifecycle_current invariant witnessNoBlockedToCreating violated -- witness
// check: component_lifecycle_current invariant onlyRetryableFailuresRetried holds
// check: component_lifecycle_current invariant witnessNoRetry violated -- witness
// check: component_lifecycle_current invariant witnessNoRetryRefused violated -- witness
// check: component_lifecycle_current invariant stopSettles holds
// check: component_lifecycle_current invariant witnessNoSettledStop violated -- witness
// check: component_lifecycle_current invariant witnessNoStopTimeout violated -- witness
// check: component_lifecycle_current temporal stopEventuallySettles holds
// check: component_lifecycle_current invariant runningStatusHasStartedActivation holds
// check: component_lifecycle_current invariant stoppedStatusHasNoActivation holds
// check: component_lifecycle_current invariant witnessNoRetryingRunning violated -- witness
// check: component_lifecycle_current invariant witnessNoStoppedStatus violated -- witness
module component_lifecycle_current {
  import component_lifecycle(
    SETTLE_BEFORE_RESTART = true,
    MAX_GENERATIONS = 1,
    MAX_REQUESTS = 3,
    MAX_MESSAGES = 1
  ).*
}

// Current behaviour across a replacement.
// check: component_lifecycle_current_replaced invariant staleWorkCannotAct holds
// check: component_lifecycle_current_replaced invariant reportIdentitiesNeverAhead holds
// check: component_lifecycle_current_replaced invariant witnessNoStaleDelivery violated -- witness
// check: component_lifecycle_current_replaced invariant witnessNoStaleReportWithCurrentEpoch violated -- witness
// check: component_lifecycle_current_replaced invariant terminalCreationFailureNeedsChangedSpecification holds
// check: component_lifecycle_current_replaced invariant witnessNoReplacementOfTerminalCreationFailure violated -- witness
// check: component_lifecycle_current_replaced invariant onlyRetryableFailuresRetried holds
// check: component_lifecycle_current_replaced invariant initializeOncePerObject holds
// check: component_lifecycle_current_replaced invariant failedStartSettledByStop holds
// check: component_lifecycle_current_replaced invariant disposeIsFinal holds
// check: component_lifecycle_current_replaced invariant disposeRetryKeepsReasonAndIntent holds
// check: component_lifecycle_current_replaced invariant disposeErasesOnlyOnRemovalOrReplacement holds
// check: component_lifecycle_current_replaced invariant quarantinedGenerationNeverRestarted holds
// check: component_lifecycle_current_replaced invariant documentedLifecycleTransitions holds
// check: component_lifecycle_current_replaced invariant documentedRealizationTransitions holds
// check: component_lifecycle_current_replaced invariant stopSettles holds
module component_lifecycle_current_replaced {
  import component_lifecycle(
    SETTLE_BEFORE_RESTART = true,
    MAX_GENERATIONS = 2,
    MAX_REQUESTS = 2,
    MAX_MESSAGES = 1
  ).*
}

// The behaviour before f6eebd313: a failed start is started again without a
// stop.
// check: component_lifecycle_unsettled_restart invariant failedStartSettledByStop violated -- f6eebd313
module component_lifecycle_unsettled_restart {
  import component_lifecycle(
    SETTLE_BEFORE_RESTART = false,
    MAX_GENERATIONS = 1,
    MAX_REQUESTS = 2,
    MAX_MESSAGES = 0
  ).*
}
