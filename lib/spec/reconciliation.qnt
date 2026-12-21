// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

// Changing a running graph: how the configuration owner accepts a desired
// state and reconciles the graph to it, how a preview is rechecked, how
// one-time directives run, how components are removed and their state
// erased, when a reconciliation is reported, and convergence.
//
// What it covers.
// - The configuration owner (management::runtime::Driver) commits each
//   request to the store (desired state, directives and the erasure of each
//   deleted component, in one transaction) before anything is realized, then
//   reconciles: it restores deleted components it never built whose
//   erasure is pending, submits the desired state with the pending erasures
//   (Command::ReconcileComponents), and then runs the pending directives
//   (finish_directives) through GraphControl::preview and reconcile.
// - The controller previews a change (DesiredMutation: SetTopology,
//   ReplaceComponent, Restart, Retry, RemoveComponents, Unbind, Bind) and,
//   under its reservation, rechecks the revision, conflicting lifecycle
//   work, the generations and operation epochs of the paused components and
//   the impact; it drains changed connections, stops and disposes
//   (subscribers first, with StateIntent::Erase for a removal carrying its
//   erasure), commits, creates, binds and starts, and replies. Its loop
//   creates deferred components (producers first), begins pending automatic
//   starts (subscribers first, not while a connection near them is still to
//   be made), and binds declared relationships in an internal
//   reconciliation (the dependency-binding pass).
// - RemovalPolicy Reject, Cascade, Orphan and Drain, for RemoveComponents
//   and Unbind.
// - The environment: requests and their directives, ComponentHandle starts
//   and stops, hooks that succeed or fail (create, start, stop), failures
//   in processing, a graph client's previews, and process restarts
//   (FailureMode::ProcessRestart) after which the host reopens the store and
//   starts the instance again.
//
// DrasiLib symbols (paths under lib/src):
// - graph/engine/controller/reconcile.rs and reconcile/: preview.rs
//   (DesiredMutation, ReconciliationPreview, preview_with_updates,
//   remove_components, dependent_closure), execute.rs (execute,
//   execute_reserved, the boundary drain, stop_instance with Retirement),
//   commit.rs (commit_desired), realize.rs (realize: Create and Connect),
//   waits.rs (stop_instance, drive_reconciliation), report.rs
//   (ReconciliationReport); controller/event_loop.rs
//   (Command::ReconcileComponents, Command::Preview, Command::Reconcile, the
//   reservation), selection.rs (check_revision), operations.rs (conflicts),
//   additions.rs (advance_additions), start.rs (begin_selected_start,
//   decide_start_members), completion.rs, dependencies.rs
//   (bind_dirty_dependencies, bind_ready_dependencies,
//   binding_dependencies, connecting), launch.rs (the operation epoch, and
//   Stop and Dispose with StateIntent::Erase); graph/engine/topology.rs
//   (resolve_required_relationships); graph/engine/builder.rs
//   (validate_unbound_relationship); graph/component/lifecycle.rs
//   (RemovalPolicy, RelationshipPolicy, ObservedComponent,
//   retried_by_reconciliation).
// - management/runtime/driver.rs (commit_prepared, adopt_committed,
//   settle_realization, realize, reconcile_active, PendingRealization),
//   runtime/prepare.rs (pending_deprovision), runtime/handle.rs (the
//   erasures a reopened driver takes), runtime/update_planning.rs
//   (finish_directives, settle_lifecycle, unbuilt_erasures),
//   management/journal.rs (accepted_directives), management/intents.rs
//   (MutationIntent, commit_mutations, directive_mutations).
// - test_support/reconciliation/checks.rs (correspondence and its Internal
//   reasons, the ordering Rules) and harness.rs (settle, converged).
// - drasi_contracts::configuration_change (ConfigurationChange,
//   ChangeDirective; components/contracts/schemas/configuration-change.schema.json).
// - lib/docs/computation-graph-maintainers-guide.md: "Live changes and
//   persisted desired state" and "Changing a running graph";
//   docs/reference/managed-configuration.md: "Acceptance, realization and
//   retries", "The configuration change journal", "Reconciliation order".
//
// Abstractions.
// - A desired state is its components and relationships (DesiredTopology);
//   resources, subscriptions, control links, recovery requirements,
//   isolation groups and component specifications are left out. Live
//   updates (ComponentManagement::assess and apply, update plans) are not
//   modeled: every change here adds, removes, replaces or restarts.
// - Generations and operation epochs are not counted: a preview records
//   whether the graph revision, or the epoch of a component it pauses,
//   moved since (an operation launched on it, including Operation::Process
//   when a start completes, or a new generation).
// - A component's observation is its realization, lifecycle and failure
//   phase; pausing is not a state, but a pause moves a running component's
//   operation epoch.
// - `held` is the state a component owns that only its constructed
//   object's dispose with StateIntent::Erase removes (its own and external
//   state). Orphan pruning at start is not modeled: it cannot reach external
//   state and keeps unconfirmed journals, so it does not replace the erase.
// - Data is one flag per relationship: it holds input its subscriber has not
//   read (in the initial state). A subscriber reads while it processes.
// - Steps the controller performs without awaiting (the commit, a binding
//   pass, an inline creation or start) are atomic; the awaits between them
//   (preview and reconcile, the boundary drain, stop, commit, realization,
//   the reply, the deferred creations and starts in the loop) are
//   interleaving points.
// - Behavior switches select a past, current or proposed behavior; each
//   instance names the behavior it checks.
//
// Bounds: one to three components in a chain, up to two relationships, one
// request, up to two handle calls or client calls, one hook failure and one
// process restart.

module reconciliation {
  // =====================================================================
  // Types
  // =====================================================================

  // DesiredTopology, reduced to its components, its relationships (both
  // endpoints declared) and its boundary_relationships (a relationship that
  // waits for an endpoint to be declared, or that a removal orphaned).
  type Topology = { comps: Set[str], edges: Set[str], boundary: Set[str] }

  // ObservedComponent, reduced to its RealizationState (real: "Pending",
  // "Creating", "Created", "CreationFailed"; "Absent" when the graph does not
  // declare the component), its ComponentLifecycle (life: "Stopped",
  // "Starting", "Running", "Stopping") and the FailurePhase of its visible
  // failure (failure: "None", "Creation", "Activation", "Stop",
  // "Processing"). Every failure is retryable.
  type Comp = { real: str, life: str, failure: str }

  // An accepted directive (management AcceptedDirective): a DirectiveAction
  // ("Replace", "Restart", "Erase") for one component, identified by the
  // revision of the request that accepted it.
  type Directive = { act: str, comp: str, rev: int }

  // A request to the configuration owner: the whole desired state it makes
  // (ApplyMode::Replace; a removal is the state without the component) and
  // its one-time `replace` and `restart` directives.
  type Request = { target: Topology, replace: Set[str], restart: Set[str] }

  // A DesiredMutation. kind: "SetTopology", "ReplaceComponent", "Restart",
  // "Retry", "RemoveComponents", "Unbind" or "Bind". `sel` is the selection
  // (components; for Bind, relationships), `policy` the RemovalPolicy
  // ("Reject", "Cascade", "Orphan", "Drain").
  type Mutation = { kind: str, target: Topology, sel: Set[str], edge: str, policy: str }

  // The impact a preview computes (ReconciliationPreview), or the reason it
  // is refused (error).
  type Plan = {
    target: Topology,
    create: Set[str],
    replace: Set[str],
    remove: Set[str],
    restart: Set[str],
    rebind: Set[str],
    unbind: Set[str],
    pause: Set[str],
    drain: Set[str],
    policy: str,
    error: str,
  }

  // The reconciliation the controller executes under its reservation
  // (operations.reconciliation). kind: "None", "Management"
  // (Command::ReconcileComponents of the configuration owner), "Directive"
  // (GraphControl::reconcile of a directive) or "Client" (GraphControl::reconcile
  // of a graph without a configuration owner). phase: "Boundary", "Stop",
  // "Commit", "Realize", "Reply". `erase` is delete_owned_resources;
  // `activate` the components the configuration owner asks to start.
  type Recon = { kind: str, phase: str, plan: Plan, erase: Set[str], committed: bool, activate: Set[str] }

  // A preview a caller holds until it calls reconcile. `revMoved` and `moved`
  // record whether the graph revision, and the generation or operation epoch
  // of a paused component, moved since; `interfered` whether a request from
  // outside (a ComponentHandle start or stop, a component's own failure)
  // touched a paused component since.
  type Preview = { owner: str, mutation: Mutation, plan: Plan, revMoved: bool, moved: Set[str], interfered: bool }

  // The configuration store (durable): the committed desired state, its
  // revision, the accepted directives whose completion is not recorded
  // (CommittedConfiguration::pending_directives) and, for the properties,
  // every component and relationship some committed revision contained.
  type Store = { topo: Topology, rev: int, pending: Set[Directive], accepted: Set[str], acceptedEdges: Set[str] }

  // The running graph (volatile). `bound` is the BindingState of each
  // relationship ("None" when not declared); `pendingCreate` is
  // operations.pending_creation, `pendingStart` operations.pending_auto_start,
  // `queued` the relationships holding input their subscriber has not read,
  // `userStopped` the components a ComponentHandle stopped
  // (lifecycle_requested).
  type Graph = {
    alive: bool,
    running: bool,
    topo: Topology,
    comps: str -> Comp,
    bound: str -> str,
    pendingCreate: Set[str],
    pendingStart: Set[str],
    queued: Set[str],
    userStopped: Set[str],
  }

  // The configuration owner's driver (management::runtime::Driver, volatile).
  // phase: "Idle", "Realize" (reconcile_active, before realize submits),
  // "AwaitRealize", "Directives" (finish_directives), "Settle"
  // (settle_lifecycle), "Previewed", "AwaitDirective", "AwaitStart".
  type Owner = {
    phase: str,
    applied: Topology,
    appliedRev: int,
    deprovision: Set[str],
    erased: Set[str],
    reopened: Set[str],
    error: bool,
    target: Topology,
    targetRev: int,
    restoring: bool,
    saved: Set[str],
    realized: Set[str],
    dir: Directive,
    visited: Set[Directive],
    done: Set[Directive],
  }

  // What the environment has used of its bounds.
  type Env = { requests: int, clientCalls: int, userCalls: int, failures: int, crashes: int }

  // A controller mutation (management::intents::MutationIntent): kind "Put",
  // "Replace", "Remove", "Restart", "Bind" or "Unbind", of a component or a
  // relationship; `erase` for a removal that erases the component's state.
  type Intent = { kind: str, id: str, erase: bool }

  // One apply, for the correspondence check
  // (test_support::reconciliation::checks::Transition).
  type Trans = {
    clean: bool,
    before: Topology,
    after: Topology,
    built: Set[str],
    running: Set[str],
    bound: Set[str],
    failed: Set[str],
    replace: Set[str],
    restart: Set[str],
    executed: Set[Intent],
  }

  // Monitors: what the behavior did so far, for the properties.
  type Mon = {
    staleExecuted: bool,
    refusedStale: bool,
    conflictRefused: bool,
    spuriousRefusal: bool,
    directiveRefused: bool,
    ineffectiveRestart: bool,
    restartApplied: bool,
    ran: Set[Directive],
    ranTwice: bool,
    effects: Set[Directive],
    directiveEarly: bool,
    directiveRan: bool,
    reportedUnbound: bool,
    boundForReport: bool,
    preservedDeletion: bool,
    erasedAfterFailure: bool,
    erasedAfterRestart: bool,
    startBeforeBind: bool,
    startedWithBinding: bool,
    subscriberFirst: bool,
    chainCreated: bool,
    heldBack: bool,
    erasedUnread: bool,
    rejectBroke: bool,
    rejectRefused: bool,
    cascadeLeft: bool,
    cascaded: bool,
    orphanBad: bool,
    orphaned: bool,
    drainBad: bool,
    drained: bool,
  }

  // =====================================================================
  // Constants
  // =====================================================================

  // The graph's shape: components, relationships (SRC produces into DST),
  // the relationships whose RelationshipPolicy is required_for_binding, those
  // that permit orphaning, and the reactions whose ReactionCompletion is
  // Accepted (acceptance-only).
  const COMPONENTS: Set[str]
  const EDGES: Set[str]
  const SRC: str -> str
  const DST: str -> str
  const REQUIRED: Set[str]
  const ORPHAN_PERMITTED: Set[str]
  const ACCEPTANCE_ONLY: Set[str]

  // The initial state: the committed desired state and the one the graph
  // runs (they differ when an accepted change waits for its reconciliation),
  // whether the instance is started, the components a ComponentHandle
  // stopped, those that failed in processing, and the relationships holding
  // unread input.
  const INITIAL_STORE: Topology
  const INITIAL_GRAPH: Topology
  const INITIAL_RUNNING: bool
  const INITIAL_STOPPED: Set[str]
  const INITIAL_FAILED: Set[str]
  const INITIAL_QUEUED: Set[str]

  // The environment and its bounds. MANAGED: a configuration owner drives
  // the graph; otherwise a graph client calls GraphControl::preview and
  // reconcile with CLIENT_MUTATIONS.
  const MANAGED: bool
  const REQUESTS: Set[Request]
  const MAX_REQUESTS: int
  const CLIENT_MUTATIONS: Set[Mutation]
  const MAX_CLIENT_CALLS: int
  const USER_LIFECYCLE: Set[str]
  const MAX_USER_CALLS: int
  const PROCESSING_FAILURES: Set[str]
  const MAX_HOOK_FAILURES: int
  const MAX_CRASHES: int

  // Behavior switches (see the instances).
  // A directive waits for its component to finish starting or stopping
  // before it previews (5049a017c, settle_lifecycle).
  const SETTLE_BEFORE_DIRECTIVE: bool
  // That wait is bounded (LIFECYCLE_SETTLE); a transition that outlasts it
  // is acted on as is.
  const SETTLE_MAY_EXPIRE: bool
  // The erase intent stays pending until the reconciliation carrying it
  // commits (4981c4655), instead of being cleared when it is submitted.
  const KEEP_ERASE_UNTIL_COMMIT: bool
  // Each deletion records a pending erase in the change journal, which a
  // reopened process executes, restoring a deleted component it never built
  // (1a915be7f, e8d0ecd41: Driver::unbuilt_erasures).
  const ERASE_JOURNALED: bool
  // A committed reconciliation runs the dependency-binding pass before it
  // replies (0cde14568).
  const BIND_BEFORE_REPORT: bool
  // A reconciliation waits for a changed connection to drain only when its
  // subscriber is processing (b84395968).
  const DRAIN_ONLY_PROCESSING: bool
  // Proposed (not in DrasiLib): the configuration owner submits a
  // reconciliation that erases a component only once the component's
  // pending creation (deferred, or restored by unbuilt_erasures) has settled.
  const ERASE_WAITS_FOR_CREATION: bool

  // =====================================================================
  // State
  // =====================================================================

  var store: Store       // durable
  var held: Set[str]     // durable: the components whose own state exists
  var graph: Graph       // volatile
  var recon: Recon       // volatile
  var prev: Preview      // volatile: the outstanding preview
  var client: str        // the graph client: "Idle", "Previewed", "Reconciling"
  var owner: Owner       // volatile
  var env: Env
  var mon: Mon
  var trans: Trans

  // =====================================================================
  // Values and helpers over the shape
  // =====================================================================

  pure val NO_TOPOLOGY: Topology = { comps: Set(), edges: Set(), boundary: Set() }
  pure val NO_PLAN: Plan = {
    target: NO_TOPOLOGY, create: Set(), replace: Set(), remove: Set(), restart: Set(),
    rebind: Set(), unbind: Set(), pause: Set(), drain: Set(), policy: "", error: "",
  }
  pure val NO_MUTATION: Mutation = { kind: "", target: NO_TOPOLOGY, sel: Set(), edge: "", policy: "" }
  pure val NO_DIRECTIVE: Directive = { act: "", comp: "", rev: 0 }
  pure val ABSENT: Comp = { real: "Absent", life: "Stopped", failure: "None" }
  pure val NO_RECON: Recon = {
    kind: "None", phase: "", plan: NO_PLAN, erase: Set(), committed: false, activate: Set(),
  }
  pure val NO_PREVIEW: Preview = {
    owner: "None", mutation: NO_MUTATION, plan: NO_PLAN, revMoved: false, moved: Set(), interfered: false,
  }
  pure val NO_MON: Mon = {
    staleExecuted: false, refusedStale: false, conflictRefused: false, spuriousRefusal: false,
    directiveRefused: false, ineffectiveRestart: false, restartApplied: false, ran: Set(),
    ranTwice: false, effects: Set(), directiveEarly: false, directiveRan: false,
    reportedUnbound: false, boundForReport: false, preservedDeletion: false,
    erasedAfterFailure: false, erasedAfterRestart: false, startBeforeBind: false,
    startedWithBinding: false, subscriberFirst: false, chainCreated: false, heldBack: false,
    erasedUnread: false, rejectBroke: false, rejectRefused: false, cascadeLeft: false,
    cascaded: false, orphanBad: false, orphaned: false, drainBad: false, drained: false,
  }

  pure def idleOwner(applied: Topology, deprovision: Set[str], reopened: Set[str]): Owner = {
    phase: "Idle", applied: applied, appliedRev: 0, deprovision: deprovision, erased: Set(),
    reopened: reopened, error: false, target: NO_TOPOLOGY, targetRev: 0, restoring: false,
    saved: Set(), realized: Set(), dir: NO_DIRECTIVE, visited: Set(), done: Set(),
  }

  pure def src(e: str): str = SRC.get(e)
  pure def dst(e: str): str = DST.get(e)
  pure def endpoints(es: Set[str]): Set[str] = es.map(e => src(e)).union(es.map(e => dst(e)))
  pure def within(es: Set[str], cs: Set[str]): Set[str] =
    es.filter(e => cs.contains(src(e)) and cs.contains(dst(e)))
  pure def downstream(s: Set[str], es: Set[str]): Set[str] =
    s.union(es.filter(e => s.contains(src(e))).map(e => dst(e)))
  // dependent_closure (reconcile/preview.rs), for chains of up to four components.
  pure def closure(s: Set[str], es: Set[str]): Set[str] = downstream(downstream(downstream(s, es), es), es)
  pure def linked(s: Set[str], es: Set[str]): Set[str] =
    s.union(endpoints(es.filter(e => s.contains(src(e)) or s.contains(dst(e)))))
  // The components connected to `s` (its part of the graph).
  pure def part(s: Set[str], es: Set[str]): Set[str] = linked(linked(linked(s, es), es), es)
  // A relationship that waits for its endpoints (required_for_binding, not
  // orphan_permitted), and one a removal may orphan.
  pure def waits(e: str): bool = REQUIRED.contains(e) and not(ORPHAN_PERMITTED.contains(e))
  pure def orphanable(e: str): bool = ORPHAN_PERMITTED.contains(e) and not(REQUIRED.contains(e))
  // DesiredTopology::resolve_required_relationships.
  pure def resolved(t: Topology): Topology = {
    val parked = t.edges.filter(e => waits(e) and not(t.comps.contains(src(e)) and t.comps.contains(dst(e))))
    val boundary = t.boundary.union(parked)
    val ready = boundary.filter(e => waits(e) and t.comps.contains(src(e)) and t.comps.contains(dst(e)))
    { comps: t.comps, edges: t.edges.exclude(parked).union(ready), boundary: boundary.exclude(ready) }
  }

  // =====================================================================
  // Helpers over the graph
  // =====================================================================

  def comp(c: str): Comp = graph.comps.get(c)
  def declared(c: str): bool = graph.topo.comps.contains(c)
  pure def builtIn(g: Graph, c: str): bool =
    g.topo.comps.contains(c) and g.comps.get(c).real == "Created" and g.comps.get(c).failure == "None"
  def built(c: str): bool = builtIn(graph, c)
  def transitioning(c: str): bool = comp(c).life == "Starting" or comp(c).life == "Stopping"
  def busy(c: str): bool = comp(c).real == "Creating" or transitioning(c)
  // Operation::Process is active.
  def processing(c: str): bool =
    declared(c) and comp(c).real == "Created" and comp(c).life == "Running" and comp(c).failure != "Processing"
  // ObservedComponent::retried_by_reconciliation.
  def retried(c: str): bool =
    declared(c) and comp(c).failure != "None" and not(comp(c).failure == "Processing" and comp(c).life == "Running")
  pure def reservation(r: Recon): Set[str] =
    r.plan.pause.union(r.plan.create).union(r.plan.replace).union(r.plan.remove).union(r.plan.restart)
  def reserved(c: str): bool = recon.kind != "None" and reservation(recon).contains(c)

  // The relationships the dependency-binding pass binds
  // (bind_ready_dependencies): declared, between built endpoints that are
  // not pending creation and have no start or stop in flight.
  pure def bindableIn(g: Graph): Set[str] = g.topo.edges.filter(e => and {
    g.bound.get(e) == "Declared",
    Set(src(e), dst(e)).forall(c => and {
      builtIn(g, c),
      g.comps.get(c).life != "Starting",
      g.comps.get(c).life != "Stopping",
      not(g.pendingCreate.contains(c)),
    }),
  })
  // binding_dependencies: a required relationship of `c` is not bound.
  pure def requiredUnbound(g: Graph, c: str): bool = or {
    g.topo.edges.exists(e => REQUIRED.contains(e) and (src(e) == c or dst(e) == c) and g.bound.get(e) != "Bound"),
    g.topo.boundary.exists(e => REQUIRED.contains(e) and (src(e) == c or dst(e) == c)),
  }
  // connecting: the parts of the graph in which a creation, or the binding
  // of a relationship between built endpoints, is still to be made.
  pure def connecting(g: Graph): Set[str] = {
    val creating = g.pendingCreate.union(g.topo.comps.filter(c => g.comps.get(c).real == "Creating"))
    val binding = g.topo.edges.filter(e => g.bound.get(e) == "Declared" and builtIn(g, src(e)) and builtIn(g, dst(e)))
    part(creating.union(binding.map(e => dst(e))), g.topo.edges)
  }
  // A pending automatic start that advance_additions begins now.
  def startable(c: str): bool = and {
    graph.pendingStart.contains(c),
    built(c),
    comp(c).life == "Stopped",
    not(connecting(graph).contains(c)),
    not(reserved(c)),
    not(requiredUnbound(graph, c)),
  }
  // StartAfterBinds: starting `cs` while a relationship in their part of the
  // graph, between built endpoints, is still declared.
  pure def startsEarly(g: Graph, cs: Set[str]): bool = cs.exists(c =>
    g.topo.edges.exists(e => and {
      part(Set(c), g.topo.edges).contains(src(e)),
      g.bound.get(e) == "Declared",
      builtIn(g, src(e)),
      builtIn(g, dst(e)),
    }))

  // The pending directives that a creation (Replace) or a start (Restart)
  // of these components carries out.
  def withEffects(m: Mon, created: Set[str], started: Set[str]): Mon = {
    ...m,
    effects: m.effects.union(store.pending.filter(d =>
      (d.act == "Replace" and created.contains(d.comp)) or (d.act == "Restart" and started.contains(d.comp)))),
  }
  // An operation launched on paused components moves their operation epoch.
  pure def touched(p: Preview, cs: Set[str]): Preview =
    if (p.owner == "None") p else { ...p, moved: p.moved.union(cs.intersect(p.plan.pause)) }
  // A commit moves the graph revision.
  pure def committedOver(p: Preview, cs: Set[str]): Preview =
    if (p.owner == "None") p else { ...p, revMoved: true, moved: p.moved.union(cs.intersect(p.plan.pause)) }
  // A request from outside touches paused components.
  pure def interfere(p: Preview, cs: Set[str]): Preview =
    if (p.owner == "None") p
    else {
      ...p,
      moved: p.moved.union(cs.intersect(p.plan.pause)),
      interfered: p.interfered or cs.intersect(p.plan.pause) != Set(),
    }

  // =====================================================================
  // Preview (controller/reconcile/preview.rs)
  // =====================================================================

  type Removal = { target: Topology, selected: Set[str], error: str }

  // remove_components: the selection (with its dependents under Cascade and
  // Drain) leaves the topology; a relationship crossing the selection is
  // refused under Reject, kept unresolved under Orphan when it permits it,
  // and removed under Cascade and Drain.
  pure def removeComponents(t: Topology, sel: Set[str], policy: str): Removal = {
    val selected = if (policy == "Cascade" or policy == "Drain") closure(sel, t.edges) else sel
    val crossing = t.edges.filter(e => selected.contains(src(e)) != selected.contains(dst(e)))
    val kept = t.comps.exclude(selected)
    val orphaned = if (policy == "Orphan") crossing else Set()
    {
      target: {
        comps: kept,
        edges: within(t.edges, kept),
        boundary: t.boundary.union(orphaned).filter(e => kept.contains(src(e)) or kept.contains(dst(e))),
      },
      selected: selected,
      error:
        if (policy == "Reject" and crossing != Set()) "removal would leave a relationship dependency"
        else if (policy == "Orphan" and crossing.exists(e => not(orphanable(e)))) "relationship does not permit orphaning"
        else "",
    }
  }

  // DesiredMutation::Unbind: the relationship leaves the topology; under
  // Orphan it is kept unresolved, under Cascade its subscriber is removed
  // with its dependents. Reject refuses nothing here.
  pure def unbindTarget(t: Topology, e: str, policy: str): Removal = {
    val rest = { comps: t.comps, edges: t.edges.exclude(Set(e)), boundary: t.boundary.exclude(Set(e)) }
    if (not(t.edges.contains(e) or t.boundary.contains(e)))
      { target: t, selected: Set(), error: "cannot unbind an undeclared relationship" }
    else if (policy == "Orphan")
      { target: { ...rest, boundary: rest.boundary.union(Set(e)) }, selected: Set(), error: "" }
    else if (policy == "Cascade" and t.comps.contains(dst(e)))
      removeComponents(rest, Set(dst(e)), "Cascade")
    else
      { target: rest, selected: Set(), error: "" }
  }

  // preview_with_updates: the impact of a change to `t`.
  def impact(t: Topology, replaceIn: Set[str], restartIn: Set[str], explicit: Set[str],
             drain: Set[str], policy: str, error: str): Plan = {
    val old = graph.topo
    val remove = old.comps.exclude(t.comps)
    val create = t.comps.exclude(old.comps)
    val replace = replaceIn.intersect(old.comps).intersect(t.comps)
    val unbind = old.edges.exclude(t.edges)
    val rebind = t.edges.filter(e => or {
      not(old.edges.contains(e)),
      explicit.contains(e),
      replace.contains(src(e)),
      replace.contains(dst(e)) and graph.bound.get(e) != "Bound",
    })
    val restart = restartIn.intersect(old.comps).exclude(remove).exclude(replace)
    val pause = endpoints(rebind.union(unbind)).union(replace).union(remove).union(restart).intersect(old.comps)
    val boundary = closure(drain, old.edges)
    {
      target: t, create: create, replace: replace, remove: remove, restart: restart,
      rebind: rebind, unbind: unbind, pause: pause, drain: drain, policy: policy,
      error:
        if (error != "") error
        else if (boundary.exists(c => old.comps.contains(c) and comp(c).failure == "Processing"))
          "cannot promise handled drain while a selected processing boundary has failed"
        else if (boundary.exists(c => ACCEPTANCE_ONLY.contains(c)))
          "cannot promise handled drain through an acceptance-only reaction"
        else if (not(t.boundary.forall(e => waits(e) or orphanable(e))))
          "unbound relationship must explicitly wait for binding or permit orphaning"
        else "",
    }
  }

  // DesiredMutation::Retry: a failed start or stop is restarted, any other
  // failure built again.
  def retryPlan(sel: Set[str]): Plan = impact(
    graph.topo,
    sel.filter(c => comp(c).failure == "Creation" or comp(c).failure == "Processing"),
    sel.filter(c => comp(c).failure == "Activation" or comp(c).failure == "Stop"),
    Set(), Set(), "",
    if (sel.exists(c => comp(c).failure == "None")) "component has no visible failure to retry" else "")

  // The configuration owner's change: SetTopology of its target, and a Retry
  // of each component retried_by_reconciliation (Command::ReconcileComponents).
  def topologyPlan(t: Topology): Plan = {
    val retry = graph.topo.comps.intersect(t.comps).filter(c => retried(c))
    impact(
      resolved(t),
      retry.filter(c => comp(c).failure == "Creation" or comp(c).failure == "Processing"),
      retry.filter(c => comp(c).failure == "Activation" or comp(c).failure == "Stop"),
      Set(), Set(), "", "")
  }

  def planOf(m: Mutation): Plan = {
    val old = graph.topo
    if (m.kind == "SetTopology") topologyPlan(m.target)
    else if (m.kind == "ReplaceComponent") impact(old, m.sel, Set(), Set(), Set(), "", "")
    else if (m.kind == "Restart") impact(old, Set(), m.sel, Set(), Set(), "", "")
    else if (m.kind == "Retry") retryPlan(m.sel)
    else if (m.kind == "RemoveComponents") {
      val r = removeComponents(old, m.sel.intersect(old.comps), m.policy)
      impact(resolved(r.target), Set(), Set(), Set(), if (m.policy == "Drain") r.selected else Set(), m.policy, r.error)
    } else if (m.kind == "Unbind") {
      val r = unbindTarget(old, m.edge, m.policy)
      val drain = if (m.policy == "Drain" and old.comps.contains(dst(m.edge))) Set(dst(m.edge)) else Set()
      impact(resolved(r.target), Set(), Set(), Set(), drain, m.policy, r.error)
    } else impact(old, Set(), Set(), m.sel, Set(), "", "")
  }

  // execute_reserved's recheck of a preview, in its order: one
  // reconciliation at a time (OperationInProgress), the revision
  // (StaleRevision), conflicting lifecycle work on a paused component
  // (OperationInProgress), the generations and operation epochs
  // (StaleGeneration) and the impact (StalePreview).
  def refusal(p: Preview): str =
    if (recon.kind != "None") "OperationInProgress"
    else if (p.revMoved) "StaleRevision"
    else if (p.plan.pause.exists(c => transitioning(c))) "OperationInProgress"
    else if (p.plan.pause.exists(c => p.moved.contains(c))) "StaleGeneration"
    else if (planOf(p.mutation) != p.plan) "StalePreview"
    else ""

  // =====================================================================
  // Commit (controller/reconcile/commit.rs, commit_desired)
  // =====================================================================

  // The new desired topology; new generations, Pending, for the created and
  // replaced components; the relationships to bind declared; the unread input
  // of a deleted relationship erased with it.
  def committedGraph(r: Recon): Graph = {
    val p = r.plan
    val fresh = p.create.union(p.replace)
    {
      ...graph,
      topo: p.target,
      comps: COMPONENTS.mapBy(c =>
        if (fresh.contains(c)) { real: "Pending", life: "Stopped", failure: "None" }
        else if (p.target.comps.contains(c)) comp(c)
        else ABSENT),
      bound: EDGES.mapBy(e =>
        if (p.rebind.contains(e)) "Declared"
        else if (p.target.edges.contains(e)) graph.bound.get(e)
        else "None"),
      queued: graph.queued.intersect(p.target.edges),
      pendingCreate:
        (if (r.kind == "Management") graph.pendingCreate.union(fresh) else graph.pendingCreate)
          .intersect(p.target.comps),
      pendingStart: graph.pendingStart.intersect(p.target.comps),
      userStopped: graph.userStopped.intersect(p.target.comps),
    }
  }

  // The mutations a committed plan executed (checks::plan_intents).
  pure def intentsOf(p: Plan, erase: Set[str]): Set[Intent] =
    p.create.map(c => { kind: "Put", id: c, erase: false })
      .union(p.replace.map(c => { kind: "Replace", id: c, erase: false }))
      .union(p.remove.map(c => { kind: "Remove", id: c, erase: erase.contains(c) }))
      .union(p.restart.map(c => { kind: "Restart", id: c, erase: false }))
      .union(p.rebind.map(e => { kind: "Bind", id: e, erase: false }))
      .union(p.unbind.map(e => { kind: "Unbind", id: e, erase: false }))

  // =====================================================================
  // Environment
  // =====================================================================

  // A request accepted by Driver::commit_prepared: the store commits the new
  // state, its directives and the erasure of each deleted component in one
  // transaction, before anything is realized.
  action apply(r: Request): bool = {
    val deleted = store.topo.comps.exclude(r.target.comps)
    val rev = store.rev + 1
    val erasures = if (ERASE_JOURNALED) deleted.map(c => { act: "Erase", comp: c, rev: rev }) else Set()
    val directives = r.replace.map(c => { act: "Replace", comp: c, rev: rev })
      .union(r.restart.map(c => { act: "Restart", comp: c, rev: rev }))
    all {
      MANAGED,
      graph.alive,
      owner.phase == "Idle",
      env.requests < MAX_REQUESTS,
      store' = {
        topo: r.target,
        rev: rev,
        pending: store.pending.union(erasures).union(directives),
        accepted: store.accepted.union(r.target.comps),
        acceptedEdges: store.acceptedEdges.union(r.target.edges),
      },
      // prepare.rs: a deleted component's erasure is pending.
      owner' = { ...owner, phase: "Realize", deprovision: owner.deprovision.union(deleted), erased: owner.erased.exclude(deleted) },
      trans' = {
        clean: quiescent,
        before: store.topo,
        after: r.target,
        built: graph.topo.comps.filter(c => comp(c).real == "Created"),
        running: graph.topo.comps.filter(c => comp(c).real == "Created" and comp(c).life == "Running"),
        bound: graph.topo.edges.filter(e => graph.bound.get(e) == "Bound"),
        failed: graph.topo.comps.filter(c => comp(c).failure != "None"),
        replace: r.replace,
        restart: r.restart,
        executed: Set(),
      },
      env' = { ...env, requests: env.requests + 1 },
      held' = held, graph' = graph, recon' = recon, prev' = prev, client' = client, mon' = mon,
    }
  }

  // DrasiLib::reconcile_desired_state, called while the last pass failed or a
  // component shows a failure it retries.
  def retryWarranted: bool = owner.error or graph.topo.comps.exists(c => retried(c))
  action retry = all {
    MANAGED, graph.alive, owner.phase == "Idle", retryWarranted,
    owner' = { ...owner, phase: "Realize" },
    store' = store, held' = held, graph' = graph, recon' = recon, prev' = prev, client' = client, env' = env, mon' = mon, trans' = trans,
  }

  // A process restart (FailureMode::ProcessRestart): everything but the
  // store and the components' own state is lost.
  action crash = all {
    graph.alive, env.crashes < MAX_CRASHES,
    graph' = {
      alive: false, running: false, topo: NO_TOPOLOGY,
      comps: COMPONENTS.mapBy(_ => ABSENT), bound: EDGES.mapBy(_ => "None"),
      pendingCreate: Set(), pendingStart: Set(), queued: Set(), userStopped: Set(),
    },
    recon' = NO_RECON, prev' = NO_PREVIEW, client' = "Idle",
    owner' = idleOwner(NO_TOPOLOGY, Set(), Set()),
    env' = { ...env, crashes: env.crashes + 1 },
    mon' = { ...mon, ran: Set() },
    trans' = { ...trans, clean: false },
    store' = store, held' = held,
  }

  // The host opens the store again and starts the instance: the driver
  // takes the journal's pending erasures (handle.rs) and reconciles.
  action reopen = {
    val erasures = if (ERASE_JOURNALED) store.pending.filter(d => d.act == "Erase").map(d => d.comp) else Set()
    all {
      not(graph.alive),
      graph' = { ...graph, alive: true, running: INITIAL_RUNNING },
      owner' = { ...idleOwner(NO_TOPOLOGY, erasures, erasures), phase: "Realize" },
      store' = store, held' = held, recon' = recon, prev' = prev, client' = client, env' = env, mon' = mon, trans' = trans,
    }
  }

  // ComponentHandle start and stop. A request that conflicts with the
  // reconciliation's reservation is queued until it ends (here: not yet
  // taken). A subscriber stops at a drained boundary.
  action userStart(c: str): bool = all {
    graph.alive, USER_LIFECYCLE.contains(c), env.userCalls < MAX_USER_CALLS,
    built(c), comp(c).life == "Stopped", not(reserved(c)), not(requiredUnbound(graph, c)),
    graph' = {
      ...graph,
      comps: graph.comps.set(c, { ...comp(c), life: "Starting" }),
      userStopped: graph.userStopped.exclude(Set(c)),
      pendingStart: graph.pendingStart.exclude(Set(c)),
    },
    prev' = interfere(prev, Set(c)),
    mon' = withEffects(mon, Set(), Set(c)),
    env' = { ...env, userCalls: env.userCalls + 1 },
    store' = store, held' = held, recon' = recon, client' = client, owner' = owner, trans' = trans,
  }

  action userStop(c: str): bool = all {
    graph.alive, USER_LIFECYCLE.contains(c), env.userCalls < MAX_USER_CALLS,
    declared(c), comp(c).life == "Running", not(reserved(c)),
    graph.queued.forall(e => dst(e) != c),
    graph' = {
      ...graph,
      comps: graph.comps.set(c, { ...comp(c), life: "Stopping" }),
      userStopped: graph.userStopped.union(Set(c)),
      pendingStart: graph.pendingStart.exclude(Set(c)),
    },
    prev' = interfere(prev, Set(c)),
    env' = { ...env, userCalls: env.userCalls + 1 },
    // A later stop supersedes a pending restart directive of the component.
    mon' = withEffects(mon, Set(), Set(c)),
    store' = store, held' = held, recon' = recon, client' = client, owner' = owner, trans' = trans,
  }

  // A running component fails in processing (FailurePhase::Processing) and
  // stops reading its input.
  action processingFailure(c: str): bool = all {
    graph.alive, PROCESSING_FAILURES.contains(c), env.failures < MAX_HOOK_FAILURES, processing(c),
    graph' = { ...graph, comps: graph.comps.set(c, { ...comp(c), failure: "Processing" }) },
    prev' = interfere(prev, Set(c)),
    env' = { ...env, failures: env.failures + 1 },
    store' = store, held' = held, recon' = recon, client' = client, owner' = owner, mon' = mon, trans' = trans,
  }

  // A graph client previews a change (GraphControl::preview); a refused
  // preview changes nothing.
  action clientPreview(m: Mutation): bool = {
    val p = planOf(m)
    all {
      not(MANAGED), graph.alive, client == "Idle", env.clientCalls < MAX_CLIENT_CALLS,
      if (p.error != "") all {
        client' = "Idle",
        prev' = prev,
        mon' = { ...mon, rejectRefused: mon.rejectRefused or m.policy == "Reject" },
      } else all {
        client' = "Previewed",
        prev' = { owner: "Client", mutation: m, plan: p, revMoved: false, moved: Set(), interfered: false },
        mon' = mon,
      },
      env' = { ...env, clientCalls: env.clientCalls + 1 },
      store' = store, held' = held, graph' = graph, recon' = recon, owner' = owner, trans' = trans,
    }
  }

  // GraphControl::reconcile of the client's preview: refused, never queued,
  // when it is stale or conflicts.
  action clientReconcile = {
    val why = refusal(prev)
    all {
      client == "Previewed", prev.owner == "Client", graph.alive,
      if (why != "") all {
        client' = "Idle",
        prev' = NO_PREVIEW,
        recon' = recon,
        mon' = { ...mon, refusedStale: mon.refusedStale or why != "OperationInProgress", conflictRefused: mon.conflictRefused or why == "OperationInProgress" },
      } else all {
        client' = "Reconciling",
        prev' = NO_PREVIEW,
        recon' = { kind: "Client", phase: "Boundary", plan: prev.plan, erase: Set(), committed: false, activate: Set() },
        mon' = { ...mon, staleExecuted: mon.staleExecuted or prev.revMoved or prev.moved.intersect(prev.plan.pause) != Set() },
      },
      store' = store, held' = held, graph' = graph, owner' = owner, env' = env, trans' = trans,
    }
  }

  // =====================================================================
  // The controller's own work (event_loop.rs, additions.rs, start.rs,
  // completion.rs, dependencies.rs)
  // =====================================================================

  // A deferred creation that advance_additions launches now: producers
  // before subscribers (7.7), and not while the component is reserved.
  def creatable(c: str): bool = and {
    graph.pendingCreate.contains(c), declared(c), comp(c).real == "Pending",
    not(reserved(c)),
    graph.topo.edges.forall(e => dst(e) != c or (not(graph.pendingCreate.contains(src(e))) and comp(src(e)).real != "Creating")),
  }

  action createLaunch(c: str): bool = all {
    graph.alive, creatable(c),
    graph' = {
      ...graph,
      comps: graph.comps.set(c, { ...comp(c), real: "Creating" }),
      pendingCreate: graph.pendingCreate.exclude(Set(c)),
    },
    prev' = touched(prev, Set(c)),
    mon' = { ...withEffects(mon, Set(c), Set()),
      subscriberFirst: mon.subscriberFirst or graph.topo.edges.exists(e => dst(e) == c and (graph.pendingCreate.contains(src(e)) or comp(src(e)).real == "Creating")),
    },
    store' = store, held' = held, recon' = recon, client' = client, owner' = owner, env' = env, trans' = trans,
  }

  // A creation completes, or fails (CreationFailed). A built component holds
  // its own state.
  action createDone(c: str): bool = {
    nondet fails = (if (env.failures < MAX_HOOK_FAILURES) Set(false, true) else Set(false)).oneOf()
    all {
      graph.alive, declared(c), comp(c).real == "Creating",
      graph' = { ...graph, comps: graph.comps.set(c,
        if (fails) { real: "CreationFailed", life: "Stopped", failure: "Creation" } else { ...comp(c), real: "Created" }) },
      held' = if (fails) held else held.union(Set(c)),
      env' = { ...env, failures: env.failures + (if (fails) 1 else 0) },
      mon' = { ...mon, chainCreated: mon.chainCreated or graph.topo.edges.exists(e => dst(e) == c and trans.executed.contains({ kind: "Put", id: src(e), erase: false }) and trans.executed.contains({ kind: "Put", id: c, erase: false })) },
      store' = store, recon' = recon, prev' = prev, client' = client, owner' = owner, trans' = trans,
    }
  }

  // advance_additions begins a pending automatic start, subscribers before
  // producers (7.7).
  action startLaunch(c: str): bool = all {
    graph.alive, startable(c),
    graph.topo.edges.forall(e => src(e) != c or not(startable(dst(e)))),
    graph' = {
      ...graph,
      comps: graph.comps.set(c, { ...comp(c), life: "Starting" }),
      pendingStart: graph.pendingStart.exclude(Set(c)),
    },
    prev' = touched(prev, Set(c)),
    mon' = { ...withEffects(mon, Set(), Set(c)),
      startBeforeBind: mon.startBeforeBind or startsEarly(graph, Set(c)),
      startedWithBinding: mon.startedWithBinding or graph.topo.edges.exists(e => (src(e) == c or dst(e) == c) and graph.bound.get(e) == "Bound"),
    },
    store' = store, held' = held, recon' = recon, client' = client, owner' = owner, env' = env, trans' = trans,
  }

  // A start completes: Operation::Process is launched (the operation epoch
  // moves); or it fails.
  action startDone(c: str): bool = {
    nondet fails = (if (env.failures < MAX_HOOK_FAILURES) Set(false, true) else Set(false)).oneOf()
    all {
      graph.alive, declared(c), comp(c).life == "Starting",
      graph' = { ...graph, comps: graph.comps.set(c,
        if (fails) { ...comp(c), life: "Stopped", failure: "Activation" } else { ...comp(c), life: "Running" }) },
      prev' = if (fails) prev else touched(prev, Set(c)),
      env' = { ...env, failures: env.failures + (if (fails) 1 else 0) },
      store' = store, held' = held, recon' = recon, client' = client, owner' = owner, mon' = mon, trans' = trans,
    }
  }

  // A ComponentHandle stop completes.
  action stopDone(c: str): bool = all {
    graph.alive, declared(c), comp(c).life == "Stopping",
    graph' = { ...graph, comps: graph.comps.set(c, { ...comp(c), life: "Stopped" }) },
    store' = store, held' = held, recon' = recon, prev' = prev, client' = client, owner' = owner, env' = env, mon' = mon, trans' = trans,
  }

  // A processing subscriber reads its input.
  action read(e: str): bool = all {
    graph.alive, graph.queued.contains(e), processing(dst(e)),
    graph' = { ...graph, queued: graph.queued.exclude(Set(e)) },
    store' = store, held' = held, recon' = recon, prev' = prev, client' = client, owner' = owner, env' = env, mon' = mon, trans' = trans,
  }

  // bind_dirty_dependencies in the controller loop: one internal
  // reconciliation binds every bindable relationship. It commits a new
  // revision, and pauses and resumes running endpoints.
  action bindPass = {
    val es = bindableIn(graph)
    all {
      graph.alive, recon.kind == "None", es != Set(),
      graph' = { ...graph, bound: EDGES.mapBy(e => if (es.contains(e)) "Bound" else graph.bound.get(e)) },
      prev' = committedOver(prev, endpoints(es).filter(c => comp(c).life == "Running")),
      trans' = { ...trans, executed: trans.executed.union(es.map(e => { kind: "Bind", id: e, erase: false })) },
      store' = store, held' = held, recon' = recon, client' = client, owner' = owner, env' = env, mon' = mon,
    }
  }

  // =====================================================================
  // A reconciliation under its reservation (controller/reconcile/execute.rs)
  // =====================================================================

  // The changed relationships holding unread input.
  def holding(r: Recon): Set[str] =
    r.plan.rebind.union(r.plan.unbind).intersect(graph.topo.edges).intersect(graph.queued)

  // A creation in flight of a removed or replaced component is aborted.
  // Then each changed relationship drains while its subscriber processes;
  // one whose subscriber does not process holds nothing back
  // (DRAIN_ONLY_PROCESSING), or is waited for until the budget expires.
  action reconBoundary = {
    val aborted = recon.plan.remove.union(recon.plan.replace).filter(c => comp(c).real == "Creating")
    all {
      graph.alive, recon.kind != "None", recon.phase == "Boundary",
      holding(recon).forall(e => not(processing(dst(e))) and DRAIN_ONLY_PROCESSING),
      graph' = { ...graph, comps: COMPONENTS.mapBy(c =>
        if (aborted.contains(c)) { real: "CreationFailed", life: "Stopped", failure: "Creation" } else comp(c)) },
      recon' = { ...recon, phase: "Stop" },
      store' = store, held' = held, prev' = prev, client' = client, owner' = owner, env' = env, mon' = mon, trans' = trans,
    }
  }

  // GraphError::ReconciliationTimeout before the commit: the report is not
  // committed.
  action reconTimeout = all {
    graph.alive, recon.kind != "None", recon.phase == "Boundary",
    not(DRAIN_ONLY_PROCESSING),
    holding(recon).exists(e => not(processing(dst(e)))),
    recon' = { ...recon, phase: "Reply", committed: false },
    mon' = { ...mon, heldBack: true },
    store' = store, held' = held, graph' = graph, prev' = prev, client' = client, owner' = owner, env' = env, trans' = trans,
  }

  // Stop and dispose, subscribers first: a removed component is disposed with
  // StateIntent::Erase when the reconciliation carries its erasure
  // (delete_owned_resources), else with Preserve; a replaced one keeps its
  // state. Only a constructed object's dispose erases what the component
  // holds: a declaration never constructed is treated as holding nothing,
  // and one whose construction was attempted but did not finish refuses an
  // erasing disposal ("unconstructed declaration has unfinished component
  // lifecycle work", launch.rs). A stop hook may fail. A failure is recorded
  // and the reconciliation does not commit. A successful stop acknowledges
  // a failure.
  action reconStop = {
    val p = recon.plan
    val stopping = p.replace.union(p.remove).union(p.restart)
    val running = stopping.filter(c => comp(c).real == "Created" and comp(c).life == "Running")
    val unfinished = p.remove.intersect(recon.erase).filter(c => comp(c).real == "CreationFailed")
    nondet failing = (if (env.failures < MAX_HOOK_FAILURES) running.union(Set("")) else Set("")).oneOf()
    val ok = failing == "" and unfinished == Set()
    val disposed = stopping.exclude(Set(failing)).exclude(unfinished)
    val erasing = p.remove.intersect(recon.erase).intersect(disposed).filter(c => comp(c).real == "Created")
    val preserving = p.remove.exclude(recon.erase).intersect(disposed)
    all {
      graph.alive, recon.kind != "None", recon.phase == "Stop",
      graph' = { ...graph, comps: COMPONENTS.mapBy(c =>
        if (c == failing) { ...comp(c), life: "Stopped", failure: "Stop" }
        else if (disposed.contains(c) and declared(c) and comp(c).real == "Created") { ...comp(c), life: "Stopped", failure: "None" }
        else comp(c)) },
      held' = held.exclude(erasing),
      recon' = { ...recon, phase: if (ok) "Commit" else "Reply" },
      prev' = touched(prev, running),
      env' = { ...env, failures: env.failures + (if (failing == "") 0 else 1) },
      mon' = { ...mon,
        preservedDeletion: mon.preservedDeletion or preserving.exists(c => MANAGED and held.contains(c) and not(store.topo.comps.contains(c))),
        erasedAfterFailure: mon.erasedAfterFailure or erasing.exists(c => comp(c).failure == "Stop"),
        erasedAfterRestart: mon.erasedAfterRestart or (erasing != Set() and env.crashes > 0),
      },
      store' = store, client' = client, owner' = owner, trans' = trans,
    }
  }

  // The commit: the dividing line for errors. The new revision is published.
  action reconCommit = {
    val p = recon.plan
    val old = graph.topo
    val removed = p.remove
    val crossing = old.edges.filter(e => removed.contains(src(e)) != removed.contains(dst(e)))
    val client_ = recon.kind == "Client"
    val directive = recon.kind == "Directive"
    all {
      graph.alive, recon.kind != "None", recon.phase == "Commit",
      graph' = committedGraph(recon),
      recon' = { ...recon, phase: "Realize", committed: true },
      prev' = committedOver(prev, p.create.union(p.replace)),
      trans' = if (recon.kind == "Management" or directive) { ...trans, executed: trans.executed.union(intentsOf(p, recon.erase)) } else trans,
      mon' = { ...mon,
        erasedUnread: mon.erasedUnread or graph.queued.intersect(p.unbind) != Set(),
        directiveEarly: mon.directiveEarly or (directive and owner.dir.rev > owner.appliedRev),
        directiveRan: mon.directiveRan or directive,
        ranTwice: mon.ranTwice or (directive and mon.ran.contains(owner.dir)),
        ran: if (directive) mon.ran.union(Set(owner.dir)) else mon.ran,
        rejectBroke: mon.rejectBroke or (client_ and p.policy == "Reject" and old.edges.exists(e =>
          REQUIRED.contains(e) and p.target.comps.contains(dst(e)) and not(p.target.edges.contains(e)))),
        cascadeLeft: mon.cascadeLeft or (client_ and p.policy == "Cascade" and old.edges.exists(e =>
          removed.contains(src(e)) and p.target.comps.contains(dst(e)))),
        cascaded: mon.cascaded or (client_ and p.policy == "Cascade" and old.edges.exists(e =>
          removed.contains(src(e)) and removed.contains(dst(e)))),
        orphanBad: mon.orphanBad or (client_ and p.policy == "Orphan" and crossing.exists(e =>
          not(p.target.boundary.contains(e) and orphanable(e)))),
        orphaned: mon.orphaned or (client_ and p.policy == "Orphan" and crossing != Set()),
        drainBad: mon.drainBad or (client_ and p.policy == "Drain" and closure(p.drain, old.edges).exists(c =>
          comp(c).failure == "Processing" or ACCEPTANCE_ONLY.contains(c))),
        drained: mon.drained or (client_ and p.policy == "Drain" and removed != Set()),
      },
      store' = store, held' = held, client' = client, owner' = owner, env' = env,
    }
  }

  // Create and Connect (7.7). The configuration owner's reconciliation defers
  // creation and activation (deferred_management_validation,
  // defer_activation); another creates its components, producers first,
  // binds the planned relationships between built endpoints and starts what
  // it created, replaced or restarted; a start whose required relationship is
  // unbound is blocked and queued.
  action reconRealize = {
    val p = recon.plan
    val fresh = p.create.union(p.replace)
    val inline = recon.kind != "Management"
    nondet failCreate = (if (inline and env.failures < MAX_HOOK_FAILURES) fresh.union(Set("")) else Set("")).oneOf()
    val created = if (inline) fresh.exclude(Set(failCreate)) else Set()
    // Launching a Create removes the component's deferred creation
    // (pending_creation), whatever its outcome.
    val g1 = { ...graph,
      pendingCreate: if (inline) graph.pendingCreate.exclude(fresh) else graph.pendingCreate,
      comps: COMPONENTS.mapBy(c =>
        if (inline and c == failCreate) { real: "CreationFailed", life: "Stopped", failure: "Creation" }
        else if (created.contains(c)) { ...comp(c), real: "Created" }
        else comp(c)) }
    val bindNow = p.rebind.filter(e => and {
      g1.topo.edges.contains(e), builtIn(g1, src(e)), builtIn(g1, dst(e)),
      not(g1.pendingCreate.contains(src(e))), not(g1.pendingCreate.contains(dst(e))),
    })
    val g2 = { ...g1, bound: EDGES.mapBy(e => if (bindNow.contains(e)) "Bound" else g1.bound.get(e)) }
    val toStart = if (inline and graph.running)
      fresh.union(p.restart).filter(c => builtIn(g2, c) and g2.comps.get(c).life == "Stopped" and not(g2.userStopped.contains(c)))
      else Set()
    val blocked = toStart.filter(c => requiredUnbound(g2, c))
    val starting = toStart.exclude(blocked)
    nondet failStart = (if (env.failures < MAX_HOOK_FAILURES and failCreate == "") starting.union(Set("")) else Set("")).oneOf()
    val g3 = { ...g2,
      comps: COMPONENTS.mapBy(c =>
        if (c == failStart) { ...g2.comps.get(c), life: "Stopped", failure: "Activation" }
        else if (starting.contains(c)) { ...g2.comps.get(c), life: "Running" }
        else g2.comps.get(c)),
      pendingStart: g2.pendingStart.union(blocked),
    }
    all {
      graph.alive, recon.kind != "None", recon.phase == "Realize",
      graph' = g3,
      held' = held.union(created),
      recon' = { ...recon, phase: "Reply" },
      prev' = touched(prev, fresh.union(starting)),
      env' = { ...env, failures: env.failures + (if (failCreate == "" and failStart == "") 0 else 1) },
      mon' = { ...withEffects(mon, created, starting.union(blocked)),
        startBeforeBind: mon.startBeforeBind or startsEarly(g2, starting),
        startedWithBinding: mon.startedWithBinding or starting.exists(c => g2.topo.edges.exists(e => (src(e) == c or dst(e) == c) and g2.bound.get(e) == "Bound")),
      },
      store' = store, client' = client, owner' = owner, trans' = trans,
    }
  }

  // The reply. The configuration owner's activation is queued
  // (pending_auto_start); with BIND_BEFORE_REPORT, a committed reconciliation
  // runs the dependency-binding pass before it replies.
  action reconReply = {
    val committed = recon.committed
    val activated = if (recon.kind == "Management" and committed)
      recon.activate.filter(c => declared(c) and comp(c).failure == "None" and comp(c).life == "Stopped" and not(graph.userStopped.contains(c)))
      else Set()
    val g1 = { ...graph, pendingStart: graph.pendingStart.union(activated) }
    val bindNow = if (BIND_BEFORE_REPORT and committed) bindableIn(g1) else Set()
    val g2 = { ...g1, bound: EDGES.mapBy(e => if (bindNow.contains(e)) "Bound" else g1.bound.get(e)) }
    // The configuration owner continues: settle_realization, then
    // finish_directives; an uncommitted report is a failed pass.
    val failed = { ...owner, phase: "Idle", error: true, restoring: false, saved: Set(),
      deprovision: owner.deprovision.union(owner.saved), visited: Set(), done: Set() }
    val realized = { ...owner,
      phase: "Directives", applied: owner.target, appliedRev: owner.targetRev,
      deprovision: if (KEEP_ERASE_UNTIL_COMMIT) owner.deprovision.exclude(owner.realized) else owner.deprovision,
      erased: owner.erased.union(owner.realized), visited: Set(), done: Set() }
    all {
      graph.alive, recon.kind != "None", recon.phase == "Reply",
      graph' = g2,
      recon' = NO_RECON,
      prev' = if (bindNow == Set()) prev else committedOver(prev, Set()),
      client' = if (recon.kind == "Client") "Idle" else client,
      owner' =
        if (recon.kind == "Management") (if (committed) realized else failed)
        else if (recon.kind == "Directive")
          (if (committed) { ...owner, phase: "Directives", visited: owner.visited.union(Set(owner.dir)), done: owner.done.union(Set(owner.dir)) } else failed)
        else owner,
      trans' = { ...trans, executed: trans.executed.union(bindNow.map(e => { kind: "Bind", id: e, erase: false })) },
      mon' = { ...mon,
        reportedUnbound: mon.reportedUnbound or (committed and bindableIn(g2) != Set()),
        boundForReport: mon.boundForReport or bindNow != Set(),
      },
      store' = store, held' = held, env' = env,
    }
  }

  // =====================================================================
  // The configuration owner (management/runtime/driver.rs,
  // update_planning.rs)
  // =====================================================================

  // reconcile_active and realize: adopt the journal's pending erasures
  // (adopt_committed), restore a deleted component this process never built
  // whose erasure is pending (unbuilt_erasures, without starting it), drop
  // the erasure of a component configured again, and submit
  // Command::ReconcileComponents with the erasures as delete_owned_resources.
  // It waits for a reconciliation in progress.
  action drvSubmit = {
    val journaled = if (ERASE_JOURNALED) store.pending.filter(d => d.act == "Erase").map(d => d.comp) else Set()
    val erased0 = if (ERASE_JOURNALED) owner.erased.intersect(journaled) else owner.erased
    val deprov0 = owner.deprovision.union(journaled.exclude(erased0))
    val restore = if (ERASE_JOURNALED)
      owner.reopened.intersect(deprov0).filter(c => not(store.topo.comps.contains(c)) and not(owner.applied.comps.contains(c)) and not(declared(c)))
      else Set()
    val restoring = restore != Set()
    val tcomps = store.topo.comps.union(restore)
    val target = if (restoring) {
        comps: tcomps,
        edges: store.topo.edges.union(within(store.acceptedEdges, tcomps).filter(e => restore.contains(src(e)) or restore.contains(dst(e)))),
        boundary: store.topo.boundary,
      } else store.topo
    val deprov1 = deprov0.exclude(target.comps)
    val p = topologyPlan(target)
    val trivial = and {
      p.target == graph.topo, p.create == Set(), p.replace == Set(), p.remove == Set(),
      p.restart == Set(), p.rebind == Set(), p.unbind == Set(),
    }
    val why =
      if (p.error != "") p.error
      else if (not(trivial) and not(deprov1.subseteq(p.remove))) "state removal requires an explicitly removed member"
      else if (not(trivial) and p.pause.exists(c => transitioning(c))) "OperationInProgress"
      else ""
    val activate =
      if (graph.running) target.comps.exclude(restore).exclude(graph.userStopped)
      else graph.topo.comps.filter(c => comp(c).life == "Running" or comp(c).life == "Starting")
    val o1 = { ...owner,
      erased: erased0.exclude(target.comps),
      reopened: owner.reopened.exclude(target.comps),
      target: target, targetRev: store.rev, restoring: restoring,
      saved: if (restoring) deprov0 else Set(),
      realized: deprov1,
      deprovision: if (KEEP_ERASE_UNTIL_COMMIT) deprov1 else Set(),
    }
    all {
      MANAGED, graph.alive, owner.phase == "Realize", recon.kind == "None",
      not(ERASE_WAITS_FOR_CREATION and deprov1.exists(c => declared(c) and
        (graph.pendingCreate.contains(c) or comp(c).real == "Pending" or comp(c).real == "Creating"))),
      if (why != "") all {
        owner' = { ...o1, phase: "Idle", error: true, restoring: false, saved: Set(), deprovision: o1.deprovision.union(o1.saved) },
        recon' = recon,
      } else all {
        // An unchanged target is reported committed at once.
        recon' = {
          kind: "Management", phase: if (trivial) "Reply" else "Boundary", plan: p,
          erase: deprov1, committed: trivial, activate: activate,
        },
        owner' = { ...o1, phase: "AwaitRealize" },
      },
      store' = store, held' = held, graph' = graph, prev' = prev, client' = client, env' = env, mon' = mon, trans' = trans,
    }
  }

  // What a directive does, from its component's observed state
  // (finish_directives): `replace` recreates a built component; `restart`
  // restarts a running one, retries a failed one, starts a stopped one, and
  // rebuilds one never built; anything else does nothing.
  action decide(d: Directive): bool = {
    val c = d.comp
    val s = comp(c)
    val kind =
      if (d.act == "Replace") (if (s.real == "Created") "ReplaceComponent" else "None")
      else if (s.real == "Created" and s.life == "Running") "Restart"
      else if (retried(c)) "Retry"
      else if (s.real == "Created" and s.failure == "None" and s.life == "Stopped") "StartMembers"
      else if (s.failure != "None" or s.real != "Created") "ReplaceComponent"
      else "None"
    val m = { kind: kind, target: NO_TOPOLOGY, sel: Set(c), edge: "", policy: "" }
    val p = planOf(m)
    val visit = { ...owner, phase: "Directives", visited: owner.visited.union(Set(d)), done: owner.done.union(Set(d)) }
    if (kind == "None") all {
      owner' = visit, graph' = graph, prev' = prev, mon' = mon,
      store' = store, held' = held, recon' = recon, client' = client, env' = env, trans' = trans,
    } else if (kind == "StartMembers") all {
      // GraphControl::start_members: a start blocked by an unbound required
      // relationship is queued.
      if (requiredUnbound(graph, c)) all {
        graph' = { ...graph, pendingStart: graph.pendingStart.union(Set(c)) },
        owner' = visit,
      } else all {
        graph' = { ...graph, comps: graph.comps.set(c, { ...s, life: "Starting" }), pendingStart: graph.pendingStart.exclude(Set(c)) },
        owner' = { ...owner, phase: "AwaitStart", dir: d },
      },
      prev' = prev,
      mon' = { ...withEffects(mon, Set(), Set(c)), ranTwice: mon.ranTwice or mon.ran.contains(d), ran: mon.ran.union(Set(d)), directiveRan: true },
      store' = store, held' = held, recon' = recon, client' = client, env' = env, trans' = trans,
    } else if (p.error != "") all {
      owner' = { ...owner, phase: "Idle", error: true, restoring: false, saved: Set(), deprovision: owner.deprovision.union(owner.saved), visited: Set(), done: Set() },
      graph' = graph, prev' = prev, mon' = mon,
      store' = store, held' = held, recon' = recon, client' = client, env' = env, trans' = trans,
    } else all {
      prev' = { owner: "Directive", mutation: m, plan: p, revMoved: false, moved: Set(), interfered: false },
      owner' = { ...owner, phase: "Previewed", dir: d },
      graph' = graph, mon' = mon,
      store' = store, held' = held, recon' = recon, client' = client, env' = env, trans' = trans,
    }
  }

  // finish_directives takes the next pending directive. An erasure completes
  // once its component is gone and a committed reconciliation erased it; a
  // directive of a component no longer configured has nothing to do.
  action drvDirective(d: Directive): bool = {
    val c = d.comp
    val configured = owner.applied.comps.contains(c)
    all {
      MANAGED, graph.alive, owner.phase == "Directives",
      store.pending.contains(d), not(owner.visited.contains(d)),
      if (d.act == "Erase") all {
        owner' = { ...owner,
          visited: owner.visited.union(Set(d)),
          done: if (not(configured) and (not(owner.deprovision.contains(c)) or owner.erased.contains(c))) owner.done.union(Set(d)) else owner.done,
        },
        graph' = graph, prev' = prev, mon' = mon,
        store' = store, held' = held, recon' = recon, client' = client, env' = env, trans' = trans,
      } else if (not(configured)) all {
        owner' = { ...owner, visited: owner.visited.union(Set(d)), done: owner.done.union(Set(d)) },
        graph' = graph, prev' = prev, mon' = mon,
        store' = store, held' = held, recon' = recon, client' = client, env' = env, trans' = trans,
      } else if (SETTLE_BEFORE_DIRECTIVE) all {
        owner' = { ...owner, phase: "Settle", dir: d },
        graph' = graph, prev' = prev, mon' = mon,
        store' = store, held' = held, recon' = recon, client' = client, env' = env, trans' = trans,
      } else decide(d),
    }
  }

  // settle_lifecycle: the directive waits until its component is neither
  // starting nor stopping, or until the bound expires.
  action drvSettled = all {
    MANAGED, graph.alive, owner.phase == "Settle",
    or { not(transitioning(owner.dir.comp)), SETTLE_MAY_EXPIRE },
    decide(owner.dir),
  }

  // control.reconcile(preview): refused when stale or conflicting, which
  // fails the whole pass: no completion of this pass is recorded.
  action drvReconcile = {
    val why = refusal(prev)
    all {
      MANAGED, graph.alive, owner.phase == "Previewed", prev.owner == "Directive",
      if (why != "") all {
        owner' = { ...owner, phase: "Idle", error: true, restoring: false, saved: Set(), deprovision: owner.deprovision.union(owner.saved), visited: Set(), done: Set() },
        prev' = NO_PREVIEW,
        recon' = recon,
        mon' = { ...mon, directiveRefused: true, spuriousRefusal: mon.spuriousRefusal or not(prev.interfered) },
      } else all {
        recon' = { kind: "Directive", phase: "Boundary", plan: prev.plan, erase: Set(), committed: false, activate: Set() },
        prev' = NO_PREVIEW,
        owner' = { ...owner, phase: "AwaitDirective" },
        mon' = { ...mon, staleExecuted: mon.staleExecuted or prev.revMoved or prev.moved.intersect(prev.plan.pause) != Set() },
      },
      store' = store, held' = held, graph' = graph, client' = client, env' = env, trans' = trans,
    }
  }

  // start_members returns once its start group is decided.
  action drvStartDone = all {
    MANAGED, graph.alive, owner.phase == "AwaitStart", comp(owner.dir.comp).life != "Starting",
    owner' = { ...owner, phase: "Directives", visited: owner.visited.union(Set(owner.dir)), done: owner.done.union(Set(owner.dir)) },
    store' = store, held' = held, graph' = graph, recon' = recon, prev' = prev, client' = client, env' = env, mon' = mon, trans' = trans,
  }

  // Every pending directive was taken: the completions of the pass are
  // recorded in the store (complete_updates). After the pass that restored
  // unbuilt erasures, reconcile_active realizes the committed state.
  action drvFinish = {
    val restarts = owner.done.filter(d => d.act == "Restart")
    all {
      MANAGED, graph.alive, owner.phase == "Directives",
      store.pending.forall(d => owner.visited.contains(d)),
      store' = { ...store, pending: store.pending.exclude(owner.done) },
      owner' =
        if (owner.restoring) { ...owner, phase: "Realize", deprovision: owner.deprovision.union(owner.saved), reopened: Set(), restoring: false, saved: Set(), visited: Set(), done: Set(), error: false }
        else { ...owner, phase: "Idle", error: false, visited: Set(), done: Set() },
      mon' = { ...mon,
        ineffectiveRestart: mon.ineffectiveRestart or restarts.exists(d => owner.applied.comps.contains(d.comp) and not(mon.effects.contains(d))),
        restartApplied: mon.restartApplied or restarts.exists(d => mon.effects.contains(d)),
      },
      held' = held, graph' = graph, recon' = recon, prev' = prev, client' = client, env' = env, trans' = trans,
    }
  }

  // =====================================================================
  // Initial state and steps
  // =====================================================================

  action init = {
    val g0 = INITIAL_GRAPH
    val deleted = g0.comps.exclude(INITIAL_STORE.comps)
    val pendingChange = INITIAL_STORE != g0
    all {
      store' = {
        topo: INITIAL_STORE,
        rev: if (pendingChange) 1 else 0,
        pending: if (ERASE_JOURNALED) deleted.map(c => { act: "Erase", comp: c, rev: 1 }) else Set(),
        accepted: g0.comps.union(INITIAL_STORE.comps),
        acceptedEdges: g0.edges.union(INITIAL_STORE.edges),
      },
      held' = g0.comps,
      graph' = {
        alive: true,
        running: INITIAL_RUNNING,
        topo: g0,
        comps: COMPONENTS.mapBy(c =>
          if (g0.comps.contains(c)) {
            real: "Created",
            life: if (INITIAL_RUNNING and not(INITIAL_STOPPED.contains(c))) "Running" else "Stopped",
            failure: if (INITIAL_FAILED.contains(c)) "Processing" else "None",
          } else ABSENT),
        bound: EDGES.mapBy(e => if (g0.edges.contains(e)) "Bound" else "None"),
        pendingCreate: Set(),
        pendingStart: Set(),
        queued: INITIAL_QUEUED,
        userStopped: INITIAL_STOPPED,
      },
      recon' = NO_RECON,
      prev' = NO_PREVIEW,
      client' = "Idle",
      owner' = { ...idleOwner(g0, deleted, Set()), phase: if (pendingChange) "Realize" else "Idle" },
      env' = { requests: 0, clientCalls: 0, userCalls: 0, failures: 0, crashes: 0 },
      mon' = NO_MON,
      trans' = {
        clean: false, before: g0, after: INITIAL_STORE, built: g0.comps, running: Set(), bound: g0.edges,
        failed: INITIAL_FAILED, replace: Set(), restart: Set(), executed: Set(),
      },
    }
  }

  action doApply = { nondet r = REQUESTS.oneOf() apply(r) }
  action doUserStart = { nondet c = COMPONENTS.oneOf() userStart(c) }
  action doUserStop = { nondet c = COMPONENTS.oneOf() userStop(c) }
  action doProcessingFailure = { nondet c = COMPONENTS.oneOf() processingFailure(c) }
  action doClientPreview = { nondet m = CLIENT_MUTATIONS.oneOf() clientPreview(m) }
  action doCreateLaunch = { nondet c = COMPONENTS.oneOf() createLaunch(c) }
  action doCreateDone = { nondet c = COMPONENTS.oneOf() createDone(c) }
  action doStartLaunch = { nondet c = COMPONENTS.oneOf() startLaunch(c) }
  action doStartDone = { nondet c = COMPONENTS.oneOf() startDone(c) }
  action doStopDone = { nondet c = COMPONENTS.oneOf() stopDone(c) }
  action doRead = { nondet e = EDGES.oneOf() read(e) }
  action doDirective = { nondet d = store.pending.oneOf() drvDirective(d) }

  // What DrasiLib does on its own, and what the host and the caller of
  // reconcile_desired_state do to keep it going.
  action systemStep = any {
    doCreateLaunch, doCreateDone, doStartLaunch, doStartDone, doStopDone, doRead, bindPass,
    reconBoundary, reconTimeout, reconStop, reconCommit, reconRealize, reconReply,
    drvSubmit, doDirective, drvSettled, drvReconcile, drvStartDone, drvFinish,
    retry, reopen,
  }

  // Requests and events from outside.
  action environmentStep = any {
    doApply, crash, doUserStart, doUserStop, doProcessingFailure,
    doClientPreview, clientReconcile,
  }

  action step = any { systemStep, environmentStep }

  // =====================================================================
  // Derived state
  // =====================================================================

  // Nothing more happens without a new request or event: no step of
  // DrasiLib's own is possible (the owner is idle and its last pass
  // succeeded, nothing is reconciling or previewed, no creation, start or
  // stop is in flight or can begin, nothing is to be bound or read), and no
  // component shows a failure a retry would act on.
  val quiescent = and {
    graph.alive,
    owner.phase == "Idle",
    not(retryWarranted),
    recon.kind == "None",
    prev.owner == "None",
    client == "Idle",
    graph.topo.comps.forall(c => not(busy(c))),
    graph.pendingCreate.forall(c => not(creatable(c))),
    graph.pendingStart.forall(c => not(startable(c))),
    bindableIn(graph) == Set(),
    graph.queued.forall(e => not(processing(dst(e)))),
  }

  // The graph runs exactly the committed desired state: every component is
  // built without a failure and runs unless the instance is stopped or a
  // handle stopped it, every relationship is bound, every directive and
  // erasure is complete and no deleted component holds state.
  val converged = and {
    graph.alive,
    graph.topo.comps == store.topo.comps,
    graph.topo.edges == store.topo.edges,
    store.topo.comps.forall(c => and {
      comp(c).real == "Created",
      comp(c).failure == "None",
      if (graph.running and not(graph.userStopped.contains(c))) comp(c).life == "Running"
      else not(transitioning(c)),
    }),
    store.topo.edges.forall(e => graph.bound.get(e) == "Bound"),
    store.pending == Set(),
    held.subseteq(store.topo.comps),
  }

  // The mutations an apply asks for (management::intents::commit_mutations
  // and directive_mutations), without the idle directives: a `replace` of a
  // component that was not built and a `restart` of one that was not running
  // (checks::correspondence).
  pure def expectedOf(t: Trans): Set[Intent] = {
    val added = t.after.comps.exclude(t.before.comps)
    val deleted = t.before.comps.exclude(t.after.comps)
    added.map(c => { kind: "Put", id: c, erase: false })
      .union(deleted.map(c => { kind: "Remove", id: c, erase: true }))
      .union(t.after.edges.exclude(t.before.edges).map(e => { kind: "Bind", id: e, erase: false }))
      .union(t.before.edges.exclude(t.after.edges).map(e => { kind: "Unbind", id: e, erase: false }))
      .union(t.replace.filter(c => t.built.contains(c) or t.executed.contains({ kind: "Replace", id: c, erase: false }))
        .map(c => { kind: "Replace", id: c, erase: false }))
      .union(t.restart.filter(c => t.running.contains(c) or t.executed.contains({ kind: "Restart", id: c, erase: false }))
        .map(c => { kind: "Restart", id: c, erase: false }))
  }

  // The internal mutations checks::correspondence allows, with their reason:
  // DependentRebind, DependentRestart and DependentReplace.
  pure def internalOf(t: Trans, i: Intent): bool = {
    val rebuilt = t.executed.filter(x => x.kind == "Put" or x.kind == "Replace" or x.kind == "Restart").map(x => x.id)
    val touchedEdges = t.executed.filter(x => x.kind == "Bind" or x.kind == "Unbind").map(x => x.id)
    if (i.kind == "Bind")
      t.before.edges.contains(i.id) and t.after.edges.contains(i.id)
        and (rebuilt.contains(src(i.id)) or rebuilt.contains(dst(i.id)) or not(t.bound.contains(i.id)))
    else if (i.kind == "Restart")
      touchedEdges.exists(e => src(e) == i.id or dst(e) == i.id)
    else if (i.kind == "Replace")
      t.failed.contains(i.id) or (not(t.built.contains(i.id)) and touchedEdges.exists(e => dst(e) == i.id))
    else false
  }

  // =====================================================================
  // Properties
  // =====================================================================

  // --- Preview and reconcile ---

  // "reconcile(preview, bindings) applies it after rechecking the revision
  // and the affected instances; a changed impact returns
  // GraphError::StalePreview" (Changing a running graph): no preview whose
  // revision, or whose paused components' generation or operation epoch,
  // moved is ever executed.
  val onlyFreshPreviewsExecute = not(mon.staleExecuted)

  // 5049a017c: a directive acts on the settled state, so its reconcile is
  // not refused (as stale, or as conflicting with lifecycle work) unless a
  // request from outside touched what it previewed. The follow-up work of
  // the change it follows (the starts, creations and bindings the
  // controller performs on its own) is not such a request.
  val directiveNotRefusedSpuriously = not(mon.spuriousRefusal)

  // finish_directives: "`restart` restarts a running component without
  // reconstruction, starts a stopped one, retries one that failed
  // retryably, and rebuilds ... one ... that was never built; each start is
  // attempted before the directive completes". A restart directive is
  // recorded complete only once a start of its component was launched or
  // queued after the directive was accepted.
  val restartDirectiveTakesEffect = not(mon.ineffectiveRestart)

  // finish_directives "confirms each through the configuration store, so
  // that each runs once (7.5)": without a process restart, no directive is
  // executed twice.
  val directiveRunsOnce = not(mon.ranTwice)

  // DirectivesAfterCommit: a directive runs only after the commit of the
  // change that accepted it.
  val directivesAfterCommit = not(mon.directiveEarly)

  // --- Removal ---

  // RemovalPolicy::Reject: "Refuse a change that breaks a required
  // dependency": a committed change under Reject never removes a required
  // relationship (required_for_binding) of a subscriber it keeps.
  val rejectKeepsRequiredInputs = not(mon.rejectBroke)

  // RemovalPolicy::Cascade: "Include the dependent components": a committed
  // Cascade removal keeps no subscriber of a component it removes.
  val cascadeRemovesDependents = not(mon.cascadeLeft)

  // RemovalPolicy::Orphan: "Keep an explicitly allowed unresolved
  // relationship": every relationship a committed Orphan removal crosses is
  // kept unresolved, and permits orphaning.
  val orphanKeepsOnlyPermitted = not(mon.orphanBad)

  // RemovalPolicy::Drain: "Wait for a supported completed-handling
  // boundary": a committed Drain removal has no member, or subscriber of
  // one, that failed in processing or only accepts what it receives.
  val drainHasHandledBoundary = not(mon.drainBad)

  // "A running subscriber reads what its producer published before the
  // connection changes; one that is not processing does not hold the change
  // back, and what it has not read on a deleted connection is erased with
  // it" (execute.rs, 7.2): a reconciliation never times out waiting for a
  // subscriber that is not processing.
  val notProcessingHoldsNothingBack = not(mon.heldBack)

  // "Every deletion ... is a stop, then dispose with StateIntent::Erase"
  // (Removing a component), and the erase intent is "retained until a
  // reconciliation carrying it commits" (4981c4655): no component whose
  // deletion the configuration owner accepted is disposed with
  // StateIntent::Preserve while it holds state.
  val deletionNeverPreserved = not(mon.preservedDeletion)

  // "An erase interrupted by a crash runs again on reopen, also for a
  // component the new process never built" (1a915be7f): when nothing more
  // happens, no deleted component holds state.
  val deletedStateErasedWhenQuiescent = (MANAGED and quiescent) implies held.subseteq(store.topo.comps)

  // --- Reporting ---

  // 0cde14568: "Bind the edges of the members this reconciliation created
  // before reporting, so its caller never sees them still binding": a
  // committed report is delivered only once no relationship between built
  // endpoints is left for the dependency-binding pass.
  val reportedAfterBinding = not(mon.reportedUnbound)

  // --- Acceptance and convergence ---

  // "Durable acceptance precedes realization": the graph declares only
  // components some committed revision of the store contains.
  val realizedOnlyAccepted = graph.topo.comps.subseteq(store.accepted)

  // Progress: when nothing more happens, the graph runs the committed
  // desired state.
  val convergedWhenQuiescent = (MANAGED and quiescent) implies converged

  // An accepted change survives a process restart and is realized after it:
  // while each of DrasiLib's own steps that stays possible eventually happens
  // (and the caller retries a failed pass, and the host reopens a restarted
  // process), the graph keeps returning to the committed desired state.
  temporal acceptedChangesRealized = and {
    weakFair(doCreateLaunch, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
    weakFair(doCreateDone, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
    weakFair(doStartLaunch, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
    weakFair(doStartDone, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
    weakFair(doStopDone, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
    weakFair(doRead, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
    weakFair(bindPass, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
    weakFair(reconBoundary, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
    weakFair(reconTimeout, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
    weakFair(reconStop, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
    weakFair(reconCommit, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
    weakFair(reconRealize, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
    weakFair(reconReply, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
    weakFair(drvSubmit, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
    weakFair(doDirective, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
    weakFair(drvSettled, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
    weakFair(drvReconcile, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
    weakFair(drvStartDone, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
    weakFair(drvFinish, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
    weakFair(retry, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
    weakFair(reopen, (store, held, graph, recon, prev, client, owner, env, mon, trans)),
  } implies always(eventually(converged))

  // --- Correspondence and order (test_support::reconciliation::checks) ---

  // correspondence: once an apply that began from a settled instance has
  // settled, every mutation executed is one the change asked for or an
  // allowed internal one (DependentRebind, DependentRestart,
  // DependentReplace), and every one it asked for was executed.
  val correspondsWhenSettled = (MANAGED and quiescent and trans.clean) implies and {
    trans.executed.forall(i => expectedOf(trans).contains(i) or internalOf(trans, i)),
    expectedOf(trans).forall(i => trans.executed.contains(i)),
  }

  // ProducersBeforeSubscribers: of a producer and its subscriber that one
  // commit creates, the producer is created first.
  val producersCreatedFirst = not(mon.subscriberFirst)

  // StartAfterBinds: nothing starts while a relationship in its part of the
  // graph, between built endpoints, is still to be bound.
  val startsAfterBinds = not(mon.startBeforeBind)

  // --- Witnesses (each expected violated) ---

  val witnessNoStaleRefusal = not(mon.refusedStale)
  val witnessNoConflictRefusal = not(mon.conflictRefused)
  val witnessNoDirectiveRefusal = not(mon.directiveRefused)
  val witnessNoRestartApplied = not(mon.restartApplied)
  val witnessNoDirectiveRun = not(mon.directiveRan)
  val witnessNoRejectRefusal = not(mon.rejectRefused)
  val witnessNoCascade = not(mon.cascaded)
  val witnessNoOrphan = not(mon.orphaned)
  val witnessNoDrain = not(mon.drained)
  val witnessNoUnreadErased = not(mon.erasedUnread)
  val witnessNoErasureAfterFailure = not(mon.erasedAfterFailure)
  val witnessNoErasureAfterRestart = not(mon.erasedAfterRestart)
  val witnessNoBindingBeforeReport = not(mon.boundForReport)
  val witnessNoChainCreated = not(mon.chainCreated)
  val witnessNoStartAfterBinding = not(mon.startedWithBinding)
  // A component was realized after a process restart.
  val witnessNoRealizationAfterRestart = not(env.crashes > 0 and graph.alive and store.topo.comps != Set() and store.topo.comps.forall(c => built(c)))
  // The instance converged after it had to retry, restart or erase.
  val witnessNoConvergenceAfterDisruption = not(converged and (env.crashes > 0 or env.failures > 0) and env.requests > 0)
  // An apply that began settled settled again with an internal mutation.
  val witnessNoInternalMutation = not(MANAGED and quiescent and trans.clean and trans.executed.exists(i => not(expectedOf(trans).contains(i))))
  // A deletion was erased.
  val witnessNoErasure = not(store.accepted.exists(c => not(store.topo.comps.contains(c)) and not(held.contains(c))))
  // An accepted change settled: nothing more happens.
  val witnessNeverSettled = not(MANAGED and quiescent and store.rev > 0)
  // An apply that began settled settled again.
  val witnessNoSettledApply = not(MANAGED and quiescent and trans.clean and env.requests > 0)
}

// ---------------------------------------------------------------------------
// Instances
// ---------------------------------------------------------------------------

// 5049a017c, before the fix: finish_directives previews a directive while its
// component is still starting or stopping. A ComponentHandle start of c is in
// flight when an apply carrying `restart: [c]` or `replace: [c]` is accepted.
// check: directive_unsettled invariant restartDirectiveTakesEffect violated -- 5049a017c
// check: directive_unsettled invariant directiveNotRefusedSpuriously violated -- 5049a017c
module directive_unsettled {
  import reconciliation(
    COMPONENTS = Set("c"),
    EDGES = Set(),
    SRC = Map(),
    DST = Map(),
    REQUIRED = Set(),
    ORPHAN_PERMITTED = Set(),
    ACCEPTANCE_ONLY = Set(),
    INITIAL_STORE = { comps: Set("c"), edges: Set(), boundary: Set() },
    INITIAL_GRAPH = { comps: Set("c"), edges: Set(), boundary: Set() },
    INITIAL_RUNNING = true,
    INITIAL_STOPPED = Set("c"),
    INITIAL_FAILED = Set(),
    INITIAL_QUEUED = Set(),
    MANAGED = true,
    REQUESTS = Set({ target: { comps: Set("c"), edges: Set(), boundary: Set() }, replace: Set(), restart: Set("c") }, { target: { comps: Set("c"), edges: Set(), boundary: Set() }, replace: Set("c"), restart: Set() }),
    MAX_REQUESTS = 1,
    CLIENT_MUTATIONS = Set(),
    MAX_CLIENT_CALLS = 0,
    USER_LIFECYCLE = Set("c"),
    MAX_USER_CALLS = 2,
    PROCESSING_FAILURES = Set(),
    MAX_HOOK_FAILURES = 0,
    MAX_CRASHES = 0,
    SETTLE_BEFORE_DIRECTIVE = false,
    SETTLE_MAY_EXPIRE = false,
    KEEP_ERASE_UNTIL_COMMIT = true,
    ERASE_JOURNALED = true,
    BIND_BEFORE_REPORT = true,
    DRAIN_ONLY_PROCESSING = true,
    ERASE_WAITS_FOR_CREATION = false
  ).*
}

// The current behavior in the same situation: the directive waits until its
// component is neither starting nor stopping (settle_lifecycle), and the
// transition finishes within LIFECYCLE_SETTLE.
// check: directive_settled invariant restartDirectiveTakesEffect holds
// check: directive_settled invariant directiveNotRefusedSpuriously holds
// check: directive_settled invariant onlyFreshPreviewsExecute holds
// check: directive_settled invariant convergedWhenQuiescent holds
// check: directive_settled invariant witnessNoRestartApplied violated -- witness
// check: directive_settled invariant witnessNoDirectiveRefusal violated -- witness
// check: directive_settled invariant witnessNoDirectiveRun violated -- witness
// check: directive_settled invariant witnessNeverSettled violated -- witness
module directive_settled {
  import reconciliation(
    COMPONENTS = Set("c"),
    EDGES = Set(),
    SRC = Map(),
    DST = Map(),
    REQUIRED = Set(),
    ORPHAN_PERMITTED = Set(),
    ACCEPTANCE_ONLY = Set(),
    INITIAL_STORE = { comps: Set("c"), edges: Set(), boundary: Set() },
    INITIAL_GRAPH = { comps: Set("c"), edges: Set(), boundary: Set() },
    INITIAL_RUNNING = true,
    INITIAL_STOPPED = Set("c"),
    INITIAL_FAILED = Set(),
    INITIAL_QUEUED = Set(),
    MANAGED = true,
    REQUESTS = Set({ target: { comps: Set("c"), edges: Set(), boundary: Set() }, replace: Set(), restart: Set("c") }, { target: { comps: Set("c"), edges: Set(), boundary: Set() }, replace: Set("c"), restart: Set() }),
    MAX_REQUESTS = 1,
    CLIENT_MUTATIONS = Set(),
    MAX_CLIENT_CALLS = 0,
    USER_LIFECYCLE = Set("c"),
    MAX_USER_CALLS = 2,
    PROCESSING_FAILURES = Set(),
    MAX_HOOK_FAILURES = 0,
    MAX_CRASHES = 0,
    SETTLE_BEFORE_DIRECTIVE = true,
    SETTLE_MAY_EXPIRE = false,
    KEEP_ERASE_UNTIL_COMMIT = true,
    ERASE_JOURNALED = true,
    BIND_BEFORE_REPORT = true,
    DRAIN_ONLY_PROCESSING = true,
    ERASE_WAITS_FOR_CREATION = false
  ).*
}

// The current behavior when a start or stop outlasts LIFECYCLE_SETTLE (10 s;
// starts may wait for readiness up to the activation budget, stops up to the
// cleanup budget): the directive acts on the transition as is.
// check: directive_settle_expires invariant restartDirectiveTakesEffect violated -- CW-198 item 1: a restart directive whose component is still starting or stopping when settle_lifecycle gives up is recorded complete without a restart
module directive_settle_expires {
  import reconciliation(
    COMPONENTS = Set("c"),
    EDGES = Set(),
    SRC = Map(),
    DST = Map(),
    REQUIRED = Set(),
    ORPHAN_PERMITTED = Set(),
    ACCEPTANCE_ONLY = Set(),
    INITIAL_STORE = { comps: Set("c"), edges: Set(), boundary: Set() },
    INITIAL_GRAPH = { comps: Set("c"), edges: Set(), boundary: Set() },
    INITIAL_RUNNING = true,
    INITIAL_STOPPED = Set("c"),
    INITIAL_FAILED = Set(),
    INITIAL_QUEUED = Set(),
    MANAGED = true,
    REQUESTS = Set({ target: { comps: Set("c"), edges: Set(), boundary: Set() }, replace: Set(), restart: Set("c") }),
    MAX_REQUESTS = 1,
    CLIENT_MUTATIONS = Set(),
    MAX_CLIENT_CALLS = 0,
    USER_LIFECYCLE = Set("c"),
    MAX_USER_CALLS = 2,
    PROCESSING_FAILURES = Set(),
    MAX_HOOK_FAILURES = 0,
    MAX_CRASHES = 0,
    SETTLE_BEFORE_DIRECTIVE = true,
    SETTLE_MAY_EXPIRE = true,
    KEEP_ERASE_UNTIL_COMMIT = true,
    ERASE_JOURNALED = true,
    BIND_BEFORE_REPORT = true,
    DRAIN_ONLY_PROCESSING = true,
    ERASE_WAITS_FOR_CREATION = false
  ).*
}

// The current behavior when the change a directive follows has follow-up
// work: an apply adds q, a subscriber of the running p, and carries `restart:
// [p]` or `replace: [p]`. q's creation, the binding of p -> q and q's start run
// in the controller loop after the change's report.
// check: directive_followup invariant directiveNotRefusedSpuriously violated -- CW-198 item 2: the follow-up creation, binding pass or start of the change a directive follows can commit a revision or move a previewed epoch between the directive's preview and reconcile
// check: directive_followup invariant restartDirectiveTakesEffect holds
// check: directive_followup invariant directiveRunsOnce holds
// check: directive_followup invariant startsAfterBinds holds
// check: directive_followup invariant reportedAfterBinding holds
// check: directive_followup invariant correspondsWhenSettled holds
// check: directive_followup invariant convergedWhenQuiescent holds
// check: directive_followup invariant witnessNoStartAfterBinding violated -- witness
// check: directive_followup invariant witnessNoDirectiveRun violated -- witness
// check: directive_followup invariant witnessNoRestartApplied violated -- witness
// check: directive_followup invariant witnessNoBindingBeforeReport violated -- witness
// check: directive_followup invariant witnessNoSettledApply violated -- witness
module directive_followup {
  import reconciliation(
    COMPONENTS = Set("p", "q"),
    EDGES = Set("pq"),
    SRC = Map("pq" -> "p"),
    DST = Map("pq" -> "q"),
    REQUIRED = Set("pq"),
    ORPHAN_PERMITTED = Set(),
    ACCEPTANCE_ONLY = Set(),
    INITIAL_STORE = { comps: Set("p"), edges: Set(), boundary: Set() },
    INITIAL_GRAPH = { comps: Set("p"), edges: Set(), boundary: Set() },
    INITIAL_RUNNING = true,
    INITIAL_STOPPED = Set(),
    INITIAL_FAILED = Set(),
    INITIAL_QUEUED = Set(),
    MANAGED = true,
    REQUESTS = Set({ target: { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() }, replace: Set(), restart: Set("p") }, { target: { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() }, replace: Set("p"), restart: Set() }),
    MAX_REQUESTS = 1,
    CLIENT_MUTATIONS = Set(),
    MAX_CLIENT_CALLS = 0,
    USER_LIFECYCLE = Set(),
    MAX_USER_CALLS = 0,
    PROCESSING_FAILURES = Set(),
    MAX_HOOK_FAILURES = 0,
    MAX_CRASHES = 0,
    SETTLE_BEFORE_DIRECTIVE = true,
    SETTLE_MAY_EXPIRE = false,
    KEEP_ERASE_UNTIL_COMMIT = true,
    ERASE_JOURNALED = true,
    BIND_BEFORE_REPORT = true,
    DRAIN_ONLY_PROCESSING = true,
    ERASE_WAITS_FOR_CREATION = false
  ).*
}

// The same change when p -> q is not required for binding
// (requiredForBinding: false): q's deferred creation completes while the
// directive's reconciliation restarts p, whose start no unbound required
// relationship blocks.
// check: directive_followup_optional invariant startsAfterBinds violated -- CW-169: a reconciliation's own start (begin_selected_start) waits only for required relationships, so a producer can start while a connection to a subscriber built meanwhile is still to be bound
module directive_followup_optional {
  import reconciliation(
    COMPONENTS = Set("p", "q"),
    EDGES = Set("pq"),
    SRC = Map("pq" -> "p"),
    DST = Map("pq" -> "q"),
    REQUIRED = Set(),
    ORPHAN_PERMITTED = Set(),
    ACCEPTANCE_ONLY = Set(),
    INITIAL_STORE = { comps: Set("p"), edges: Set(), boundary: Set() },
    INITIAL_GRAPH = { comps: Set("p"), edges: Set(), boundary: Set() },
    INITIAL_RUNNING = true,
    INITIAL_STOPPED = Set(),
    INITIAL_FAILED = Set(),
    INITIAL_QUEUED = Set(),
    MANAGED = true,
    REQUESTS = Set({ target: { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() }, replace: Set(), restart: Set("p") }),
    MAX_REQUESTS = 1,
    CLIENT_MUTATIONS = Set(),
    MAX_CLIENT_CALLS = 0,
    USER_LIFECYCLE = Set(),
    MAX_USER_CALLS = 0,
    PROCESSING_FAILURES = Set(),
    MAX_HOOK_FAILURES = 0,
    MAX_CRASHES = 0,
    SETTLE_BEFORE_DIRECTIVE = true,
    SETTLE_MAY_EXPIRE = false,
    KEEP_ERASE_UNTIL_COMMIT = true,
    ERASE_JOURNALED = true,
    BIND_BEFORE_REPORT = true,
    DRAIN_ONLY_PROCESSING = true,
    ERASE_WAITS_FOR_CREATION = false
  ).*
}

// 4981c4655, before the fix: the configuration owner clears the erase intent
// (pending_deprovision) when it submits the reconciliation, and the deletion is
// not journaled. The removal of q fails at its stop, and the retry removes q
// with StateIntent::Preserve.
// check: erase_cleared_on_submit invariant deletionNeverPreserved violated -- 4981c4655
// check: erase_cleared_on_submit invariant correspondsWhenSettled violated -- 4981c4655: the executed removal does not erase
module erase_cleared_on_submit {
  import reconciliation(
    COMPONENTS = Set("p", "q"),
    EDGES = Set("pq"),
    SRC = Map("pq" -> "p"),
    DST = Map("pq" -> "q"),
    REQUIRED = Set("pq"),
    ORPHAN_PERMITTED = Set(),
    ACCEPTANCE_ONLY = Set(),
    INITIAL_STORE = { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() },
    INITIAL_GRAPH = { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() },
    INITIAL_RUNNING = true,
    INITIAL_STOPPED = Set(),
    INITIAL_FAILED = Set(),
    INITIAL_QUEUED = Set(),
    MANAGED = true,
    REQUESTS = Set({ target: { comps: Set("p"), edges: Set(), boundary: Set() }, replace: Set(), restart: Set() }),
    MAX_REQUESTS = 1,
    CLIENT_MUTATIONS = Set(),
    MAX_CLIENT_CALLS = 0,
    USER_LIFECYCLE = Set(),
    MAX_USER_CALLS = 0,
    PROCESSING_FAILURES = Set(),
    MAX_HOOK_FAILURES = 1,
    MAX_CRASHES = 0,
    SETTLE_BEFORE_DIRECTIVE = true,
    SETTLE_MAY_EXPIRE = false,
    KEEP_ERASE_UNTIL_COMMIT = false,
    ERASE_JOURNALED = false,
    BIND_BEFORE_REPORT = true,
    DRAIN_ONLY_PROCESSING = true,
    ERASE_WAITS_FOR_CREATION = false
  ).*
}

// After 4981c4655 and before 1a915be7f: the erase intent is kept until the
// reconciliation commits, but only in memory. A process restart between the
// acceptance of q's deletion and its erasure loses it.
// check: erase_kept_in_memory invariant deletionNeverPreserved holds
// check: erase_kept_in_memory invariant deletedStateErasedWhenQuiescent violated -- 1a915be7f
// check: erase_kept_in_memory invariant witnessNoErasure violated -- witness
module erase_kept_in_memory {
  import reconciliation(
    COMPONENTS = Set("p", "q"),
    EDGES = Set("pq"),
    SRC = Map("pq" -> "p"),
    DST = Map("pq" -> "q"),
    REQUIRED = Set("pq"),
    ORPHAN_PERMITTED = Set(),
    ACCEPTANCE_ONLY = Set(),
    INITIAL_STORE = { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() },
    INITIAL_GRAPH = { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() },
    INITIAL_RUNNING = true,
    INITIAL_STOPPED = Set(),
    INITIAL_FAILED = Set(),
    INITIAL_QUEUED = Set(),
    MANAGED = true,
    REQUESTS = Set({ target: { comps: Set("p"), edges: Set(), boundary: Set() }, replace: Set(), restart: Set() }),
    MAX_REQUESTS = 1,
    CLIENT_MUTATIONS = Set(),
    MAX_CLIENT_CALLS = 0,
    USER_LIFECYCLE = Set(),
    MAX_USER_CALLS = 0,
    PROCESSING_FAILURES = Set(),
    MAX_HOOK_FAILURES = 1,
    MAX_CRASHES = 1,
    SETTLE_BEFORE_DIRECTIVE = true,
    SETTLE_MAY_EXPIRE = false,
    KEEP_ERASE_UNTIL_COMMIT = true,
    ERASE_JOURNALED = false,
    BIND_BEFORE_REPORT = true,
    DRAIN_ONLY_PROCESSING = true,
    ERASE_WAITS_FOR_CREATION = false
  ).*
}

// The current behavior: each deletion records a pending erasure in the change
// journal, and the intent stays until the reconciliation carrying it commits.
// The removal of q may fail at its stop and is retried.
// check: erase_journaled invariant deletionNeverPreserved holds
// check: erase_journaled invariant deletedStateErasedWhenQuiescent holds
// check: erase_journaled invariant correspondsWhenSettled holds
// check: erase_journaled invariant convergedWhenQuiescent holds
// check: erase_journaled invariant witnessNoErasureAfterFailure violated -- witness
// check: erase_journaled invariant witnessNoSettledApply violated -- witness
// check: erase_journaled invariant witnessNoConvergenceAfterDisruption violated -- witness
module erase_journaled {
  import reconciliation(
    COMPONENTS = Set("p", "q"),
    EDGES = Set("pq"),
    SRC = Map("pq" -> "p"),
    DST = Map("pq" -> "q"),
    REQUIRED = Set("pq"),
    ORPHAN_PERMITTED = Set(),
    ACCEPTANCE_ONLY = Set(),
    INITIAL_STORE = { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() },
    INITIAL_GRAPH = { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() },
    INITIAL_RUNNING = true,
    INITIAL_STOPPED = Set(),
    INITIAL_FAILED = Set(),
    INITIAL_QUEUED = Set(),
    MANAGED = true,
    REQUESTS = Set({ target: { comps: Set("p"), edges: Set(), boundary: Set() }, replace: Set(), restart: Set() }),
    MAX_REQUESTS = 1,
    CLIENT_MUTATIONS = Set(),
    MAX_CLIENT_CALLS = 0,
    USER_LIFECYCLE = Set(),
    MAX_USER_CALLS = 0,
    PROCESSING_FAILURES = Set(),
    MAX_HOOK_FAILURES = 1,
    MAX_CRASHES = 0,
    SETTLE_BEFORE_DIRECTIVE = true,
    SETTLE_MAY_EXPIRE = false,
    KEEP_ERASE_UNTIL_COMMIT = true,
    ERASE_JOURNALED = true,
    BIND_BEFORE_REPORT = true,
    DRAIN_ONLY_PROCESSING = true,
    ERASE_WAITS_FOR_CREATION = false
  ).*
}

// The current behavior across a process restart. The reopened process builds
// its components again, deferring their creation; it restores q, which it never
// built, to remove it with its state erased (unbuilt_erasures), or an apply
// deletes q. Nothing waits for q to be built before the reconciliation that
// removes it.
// check: erase_journaled_restart invariant deletionNeverPreserved holds
// check: erase_journaled_restart invariant deletedStateErasedWhenQuiescent violated -- CW-145: after a restart, a component can be removed before its object is built again, and the removal of an unconstructed declaration skips its dispose, so what it holds is not erased
// check: erase_journaled_restart invariant witnessNoErasureAfterRestart violated -- witness
module erase_journaled_restart {
  import reconciliation(
    COMPONENTS = Set("p", "q"),
    EDGES = Set("pq"),
    SRC = Map("pq" -> "p"),
    DST = Map("pq" -> "q"),
    REQUIRED = Set("pq"),
    ORPHAN_PERMITTED = Set(),
    ACCEPTANCE_ONLY = Set(),
    INITIAL_STORE = { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() },
    INITIAL_GRAPH = { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() },
    INITIAL_RUNNING = true,
    INITIAL_STOPPED = Set(),
    INITIAL_FAILED = Set(),
    INITIAL_QUEUED = Set(),
    MANAGED = true,
    REQUESTS = Set({ target: { comps: Set("p"), edges: Set(), boundary: Set() }, replace: Set(), restart: Set() }),
    MAX_REQUESTS = 1,
    CLIENT_MUTATIONS = Set(),
    MAX_CLIENT_CALLS = 0,
    USER_LIFECYCLE = Set(),
    MAX_USER_CALLS = 0,
    PROCESSING_FAILURES = Set(),
    MAX_HOOK_FAILURES = 0,
    MAX_CRASHES = 1,
    SETTLE_BEFORE_DIRECTIVE = true,
    SETTLE_MAY_EXPIRE = false,
    KEEP_ERASE_UNTIL_COMMIT = true,
    ERASE_JOURNALED = true,
    BIND_BEFORE_REPORT = true,
    DRAIN_ONLY_PROCESSING = true,
    ERASE_WAITS_FOR_CREATION = false
  ).*
}

// Proposed: the configuration owner submits a reconciliation that erases a
// component only once the component's pending creation has settled.
// check: erase_waits_for_creation invariant deletionNeverPreserved holds
// check: erase_waits_for_creation invariant deletedStateErasedWhenQuiescent holds
// check: erase_waits_for_creation invariant convergedWhenQuiescent holds
// check: erase_waits_for_creation invariant witnessNoErasureAfterRestart violated -- witness
// check: erase_waits_for_creation invariant witnessNoConvergenceAfterDisruption violated -- witness
module erase_waits_for_creation {
  import reconciliation(
    COMPONENTS = Set("p", "q"),
    EDGES = Set("pq"),
    SRC = Map("pq" -> "p"),
    DST = Map("pq" -> "q"),
    REQUIRED = Set("pq"),
    ORPHAN_PERMITTED = Set(),
    ACCEPTANCE_ONLY = Set(),
    INITIAL_STORE = { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() },
    INITIAL_GRAPH = { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() },
    INITIAL_RUNNING = true,
    INITIAL_STOPPED = Set(),
    INITIAL_FAILED = Set(),
    INITIAL_QUEUED = Set(),
    MANAGED = true,
    REQUESTS = Set({ target: { comps: Set("p"), edges: Set(), boundary: Set() }, replace: Set(), restart: Set() }),
    MAX_REQUESTS = 1,
    CLIENT_MUTATIONS = Set(),
    MAX_CLIENT_CALLS = 0,
    USER_LIFECYCLE = Set(),
    MAX_USER_CALLS = 0,
    PROCESSING_FAILURES = Set(),
    MAX_HOOK_FAILURES = 0,
    MAX_CRASHES = 1,
    SETTLE_BEFORE_DIRECTIVE = true,
    SETTLE_MAY_EXPIRE = false,
    KEEP_ERASE_UNTIL_COMMIT = true,
    ERASE_JOURNALED = true,
    BIND_BEFORE_REPORT = true,
    DRAIN_ONLY_PROCESSING = true,
    ERASE_WAITS_FOR_CREATION = true
  ).*
}

// 0cde14568, before the fix: a committed reconciliation replies before the
// dependency-binding pass. An apply adds q, a subscriber of p, with `restart:
// [p]`; q's deferred creation completes while the directive's reconciliation
// runs.
// check: report_before_binding invariant reportedAfterBinding violated -- 0cde14568
module report_before_binding {
  import reconciliation(
    COMPONENTS = Set("p", "q"),
    EDGES = Set("pq"),
    SRC = Map("pq" -> "p"),
    DST = Map("pq" -> "q"),
    REQUIRED = Set("pq"),
    ORPHAN_PERMITTED = Set(),
    ACCEPTANCE_ONLY = Set(),
    INITIAL_STORE = { comps: Set("p"), edges: Set(), boundary: Set() },
    INITIAL_GRAPH = { comps: Set("p"), edges: Set(), boundary: Set() },
    INITIAL_RUNNING = true,
    INITIAL_STOPPED = Set(),
    INITIAL_FAILED = Set(),
    INITIAL_QUEUED = Set(),
    MANAGED = true,
    REQUESTS = Set({ target: { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() }, replace: Set(), restart: Set("p") }),
    MAX_REQUESTS = 1,
    CLIENT_MUTATIONS = Set(),
    MAX_CLIENT_CALLS = 0,
    USER_LIFECYCLE = Set(),
    MAX_USER_CALLS = 0,
    PROCESSING_FAILURES = Set(),
    MAX_HOOK_FAILURES = 0,
    MAX_CRASHES = 0,
    SETTLE_BEFORE_DIRECTIVE = true,
    SETTLE_MAY_EXPIRE = false,
    KEEP_ERASE_UNTIL_COMMIT = true,
    ERASE_JOURNALED = true,
    BIND_BEFORE_REPORT = false,
    DRAIN_ONLY_PROCESSING = true,
    ERASE_WAITS_FOR_CREATION = false
  ).*
}

// The current behavior: the reconcile handlers run the binding pass after a
// committed reconciliation and before replying.
// check: report_after_binding invariant reportedAfterBinding holds
// check: report_after_binding invariant witnessNoBindingBeforeReport violated -- witness
module report_after_binding {
  import reconciliation(
    COMPONENTS = Set("p", "q"),
    EDGES = Set("pq"),
    SRC = Map("pq" -> "p"),
    DST = Map("pq" -> "q"),
    REQUIRED = Set("pq"),
    ORPHAN_PERMITTED = Set(),
    ACCEPTANCE_ONLY = Set(),
    INITIAL_STORE = { comps: Set("p"), edges: Set(), boundary: Set() },
    INITIAL_GRAPH = { comps: Set("p"), edges: Set(), boundary: Set() },
    INITIAL_RUNNING = true,
    INITIAL_STOPPED = Set(),
    INITIAL_FAILED = Set(),
    INITIAL_QUEUED = Set(),
    MANAGED = true,
    REQUESTS = Set({ target: { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() }, replace: Set(), restart: Set("p") }),
    MAX_REQUESTS = 1,
    CLIENT_MUTATIONS = Set(),
    MAX_CLIENT_CALLS = 0,
    USER_LIFECYCLE = Set(),
    MAX_USER_CALLS = 0,
    PROCESSING_FAILURES = Set(),
    MAX_HOOK_FAILURES = 0,
    MAX_CRASHES = 0,
    SETTLE_BEFORE_DIRECTIVE = true,
    SETTLE_MAY_EXPIRE = false,
    KEEP_ERASE_UNTIL_COMMIT = true,
    ERASE_JOURNALED = true,
    BIND_BEFORE_REPORT = true,
    DRAIN_ONLY_PROCESSING = true,
    ERASE_WAITS_FOR_CREATION = false
  ).*
}

// b84395968, before the fix: a reconciliation waits for every changed
// connection holding unread input to drain. q failed in processing and holds
// input from p; an accepted change removes q.
// check: drain_any_reader invariant notProcessingHoldsNothingBack violated -- b84395968
module drain_any_reader {
  import reconciliation(
    COMPONENTS = Set("p", "q"),
    EDGES = Set("pq"),
    SRC = Map("pq" -> "p"),
    DST = Map("pq" -> "q"),
    REQUIRED = Set("pq"),
    ORPHAN_PERMITTED = Set(),
    ACCEPTANCE_ONLY = Set(),
    INITIAL_STORE = { comps: Set("p"), edges: Set(), boundary: Set() },
    INITIAL_GRAPH = { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() },
    INITIAL_RUNNING = true,
    INITIAL_STOPPED = Set(),
    INITIAL_FAILED = Set("q"),
    INITIAL_QUEUED = Set("pq"),
    MANAGED = true,
    REQUESTS = Set(),
    MAX_REQUESTS = 0,
    CLIENT_MUTATIONS = Set(),
    MAX_CLIENT_CALLS = 0,
    USER_LIFECYCLE = Set(),
    MAX_USER_CALLS = 0,
    PROCESSING_FAILURES = Set(),
    MAX_HOOK_FAILURES = 0,
    MAX_CRASHES = 0,
    SETTLE_BEFORE_DIRECTIVE = true,
    SETTLE_MAY_EXPIRE = false,
    KEEP_ERASE_UNTIL_COMMIT = true,
    ERASE_JOURNALED = true,
    BIND_BEFORE_REPORT = true,
    DRAIN_ONLY_PROCESSING = false,
    ERASE_WAITS_FOR_CREATION = false
  ).*
}

// The current behavior: only a processing subscriber drains its input; what a
// removed subscriber has not read is erased with its connection.
// check: drain_processing_reader invariant notProcessingHoldsNothingBack holds
// check: drain_processing_reader invariant convergedWhenQuiescent holds
// check: drain_processing_reader invariant witnessNoUnreadErased violated -- witness
// check: drain_processing_reader invariant witnessNeverSettled violated -- witness
module drain_processing_reader {
  import reconciliation(
    COMPONENTS = Set("p", "q"),
    EDGES = Set("pq"),
    SRC = Map("pq" -> "p"),
    DST = Map("pq" -> "q"),
    REQUIRED = Set("pq"),
    ORPHAN_PERMITTED = Set(),
    ACCEPTANCE_ONLY = Set(),
    INITIAL_STORE = { comps: Set("p"), edges: Set(), boundary: Set() },
    INITIAL_GRAPH = { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() },
    INITIAL_RUNNING = true,
    INITIAL_STOPPED = Set(),
    INITIAL_FAILED = Set("q"),
    INITIAL_QUEUED = Set("pq"),
    MANAGED = true,
    REQUESTS = Set(),
    MAX_REQUESTS = 0,
    CLIENT_MUTATIONS = Set(),
    MAX_CLIENT_CALLS = 0,
    USER_LIFECYCLE = Set(),
    MAX_USER_CALLS = 0,
    PROCESSING_FAILURES = Set(),
    MAX_HOOK_FAILURES = 0,
    MAX_CRASHES = 0,
    SETTLE_BEFORE_DIRECTIVE = true,
    SETTLE_MAY_EXPIRE = false,
    KEEP_ERASE_UNTIL_COMMIT = true,
    ERASE_JOURNALED = true,
    BIND_BEFORE_REPORT = true,
    DRAIN_ONLY_PROCESSING = true,
    ERASE_WAITS_FOR_CREATION = false
  ).*
}

// A graph without a configuration owner: a client previews and reconciles
// RemoveComponents with each RemovalPolicy, while components may be stopped
// and started through their handles, fail in processing, or emit. p -> q is
// required; q -> r permits orphaning; r only accepts what it receives.
// check: client_removals invariant rejectKeepsRequiredInputs holds
// check: client_removals invariant cascadeRemovesDependents holds
// check: client_removals invariant orphanKeepsOnlyPermitted holds
// check: client_removals invariant drainHasHandledBoundary holds
// check: client_removals invariant onlyFreshPreviewsExecute holds
// check: client_removals invariant witnessNoRejectRefusal violated -- witness
// check: client_removals invariant witnessNoCascade violated -- witness
// check: client_removals invariant witnessNoOrphan violated -- witness
// check: client_removals invariant witnessNoDrain violated -- witness
// check: client_removals invariant witnessNoStaleRefusal violated -- witness
// check: client_removals invariant witnessNoConflictRefusal violated -- witness
module client_removals {
  import reconciliation(
    COMPONENTS = Set("p", "q", "r"),
    EDGES = Set("pq", "qr"),
    SRC = Map("pq" -> "p", "qr" -> "q"),
    DST = Map("pq" -> "q", "qr" -> "r"),
    REQUIRED = Set("pq"),
    ORPHAN_PERMITTED = Set("qr"),
    ACCEPTANCE_ONLY = Set("r"),
    INITIAL_STORE = { comps: Set("p", "q", "r"), edges: Set("pq", "qr"), boundary: Set() },
    INITIAL_GRAPH = { comps: Set("p", "q", "r"), edges: Set("pq", "qr"), boundary: Set() },
    INITIAL_RUNNING = true,
    INITIAL_STOPPED = Set(),
    INITIAL_FAILED = Set(),
    INITIAL_QUEUED = Set(),
    MANAGED = false,
    REQUESTS = Set(),
    MAX_REQUESTS = 0,
    CLIENT_MUTATIONS = Set({ kind: "RemoveComponents", target: { comps: Set(), edges: Set(), boundary: Set() }, sel: Set("p"), edge: "", policy: "Reject" }, { kind: "RemoveComponents", target: { comps: Set(), edges: Set(), boundary: Set() }, sel: Set("p"), edge: "", policy: "Cascade" }, { kind: "RemoveComponents", target: { comps: Set(), edges: Set(), boundary: Set() }, sel: Set("p"), edge: "", policy: "Orphan" }, { kind: "RemoveComponents", target: { comps: Set(), edges: Set(), boundary: Set() }, sel: Set("p"), edge: "", policy: "Drain" }, { kind: "RemoveComponents", target: { comps: Set(), edges: Set(), boundary: Set() }, sel: Set("q"), edge: "", policy: "Reject" }, { kind: "RemoveComponents", target: { comps: Set(), edges: Set(), boundary: Set() }, sel: Set("q"), edge: "", policy: "Cascade" }, { kind: "RemoveComponents", target: { comps: Set(), edges: Set(), boundary: Set() }, sel: Set("q"), edge: "", policy: "Orphan" }, { kind: "RemoveComponents", target: { comps: Set(), edges: Set(), boundary: Set() }, sel: Set("q"), edge: "", policy: "Drain" }, { kind: "RemoveComponents", target: { comps: Set(), edges: Set(), boundary: Set() }, sel: Set("r"), edge: "", policy: "Reject" }, { kind: "RemoveComponents", target: { comps: Set(), edges: Set(), boundary: Set() }, sel: Set("r"), edge: "", policy: "Cascade" }, { kind: "RemoveComponents", target: { comps: Set(), edges: Set(), boundary: Set() }, sel: Set("r"), edge: "", policy: "Orphan" }, { kind: "RemoveComponents", target: { comps: Set(), edges: Set(), boundary: Set() }, sel: Set("r"), edge: "", policy: "Drain" }),
    MAX_CLIENT_CALLS = 2,
    USER_LIFECYCLE = Set("q"),
    MAX_USER_CALLS = 1,
    PROCESSING_FAILURES = Set("q"),
    MAX_HOOK_FAILURES = 1,
    MAX_CRASHES = 0,
    SETTLE_BEFORE_DIRECTIVE = true,
    SETTLE_MAY_EXPIRE = false,
    KEEP_ERASE_UNTIL_COMMIT = true,
    ERASE_JOURNALED = true,
    BIND_BEFORE_REPORT = true,
    DRAIN_ONLY_PROCESSING = true,
    ERASE_WAITS_FOR_CREATION = false
  ).*
}

// The same graph, with Unbind under each RemovalPolicy. CW-35: Unbind ignores
// Reject and removes a required relationship of a subscriber it keeps.
// check: client_unbinds invariant rejectKeepsRequiredInputs violated -- CW-35
// check: client_unbinds invariant cascadeRemovesDependents holds
// check: client_unbinds invariant witnessNoCascade violated -- witness
module client_unbinds {
  import reconciliation(
    COMPONENTS = Set("p", "q", "r"),
    EDGES = Set("pq", "qr"),
    SRC = Map("pq" -> "p", "qr" -> "q"),
    DST = Map("pq" -> "q", "qr" -> "r"),
    REQUIRED = Set("pq"),
    ORPHAN_PERMITTED = Set("qr"),
    ACCEPTANCE_ONLY = Set("r"),
    INITIAL_STORE = { comps: Set("p", "q", "r"), edges: Set("pq", "qr"), boundary: Set() },
    INITIAL_GRAPH = { comps: Set("p", "q", "r"), edges: Set("pq", "qr"), boundary: Set() },
    INITIAL_RUNNING = true,
    INITIAL_STOPPED = Set(),
    INITIAL_FAILED = Set(),
    INITIAL_QUEUED = Set(),
    MANAGED = false,
    REQUESTS = Set(),
    MAX_REQUESTS = 0,
    CLIENT_MUTATIONS = Set({ kind: "Unbind", target: { comps: Set(), edges: Set(), boundary: Set() }, sel: Set(), edge: "pq", policy: "Reject" }, { kind: "Unbind", target: { comps: Set(), edges: Set(), boundary: Set() }, sel: Set(), edge: "pq", policy: "Cascade" }, { kind: "Unbind", target: { comps: Set(), edges: Set(), boundary: Set() }, sel: Set(), edge: "pq", policy: "Orphan" }, { kind: "Unbind", target: { comps: Set(), edges: Set(), boundary: Set() }, sel: Set(), edge: "pq", policy: "Drain" }, { kind: "Unbind", target: { comps: Set(), edges: Set(), boundary: Set() }, sel: Set(), edge: "qr", policy: "Reject" }, { kind: "Unbind", target: { comps: Set(), edges: Set(), boundary: Set() }, sel: Set(), edge: "qr", policy: "Cascade" }, { kind: "Unbind", target: { comps: Set(), edges: Set(), boundary: Set() }, sel: Set(), edge: "qr", policy: "Orphan" }, { kind: "Unbind", target: { comps: Set(), edges: Set(), boundary: Set() }, sel: Set(), edge: "qr", policy: "Drain" }),
    MAX_CLIENT_CALLS = 1,
    USER_LIFECYCLE = Set(),
    MAX_USER_CALLS = 0,
    PROCESSING_FAILURES = Set(),
    MAX_HOOK_FAILURES = 0,
    MAX_CRASHES = 0,
    SETTLE_BEFORE_DIRECTIVE = true,
    SETTLE_MAY_EXPIRE = false,
    KEEP_ERASE_UNTIL_COMMIT = true,
    ERASE_JOURNALED = true,
    BIND_BEFORE_REPORT = true,
    DRAIN_ONLY_PROCESSING = true,
    ERASE_WAITS_FOR_CREATION = false
  ).*
}

// The current behavior over an apply, a failed hook and a process restart:
// p runs; an apply adds its subscriber q, and replaces or restarts p.
// check: convergence invariant convergedWhenQuiescent holds
// check: convergence invariant realizedOnlyAccepted holds
// check: convergence invariant directivesAfterCommit holds
// check: convergence invariant producersCreatedFirst holds
// check: convergence invariant startsAfterBinds holds
// check: convergence invariant correspondsWhenSettled holds
// check: convergence temporal acceptedChangesRealized holds
// check: convergence invariant witnessNoConvergenceAfterDisruption violated -- witness
// check: convergence invariant witnessNoRealizationAfterRestart violated -- witness
// check: convergence invariant witnessNoInternalMutation violated -- witness
// check: convergence invariant witnessNoChainCreated violated -- witness
// check: convergence invariant witnessNoDirectiveRun violated -- witness
// check: convergence invariant witnessNoStartAfterBinding violated -- witness
module convergence {
  import reconciliation(
    COMPONENTS = Set("p", "q"),
    EDGES = Set("pq"),
    SRC = Map("pq" -> "p"),
    DST = Map("pq" -> "q"),
    REQUIRED = Set("pq"),
    ORPHAN_PERMITTED = Set(),
    ACCEPTANCE_ONLY = Set(),
    INITIAL_STORE = { comps: Set("p"), edges: Set(), boundary: Set() },
    INITIAL_GRAPH = { comps: Set("p"), edges: Set(), boundary: Set() },
    INITIAL_RUNNING = true,
    INITIAL_STOPPED = Set(),
    INITIAL_FAILED = Set(),
    INITIAL_QUEUED = Set(),
    MANAGED = true,
    REQUESTS = Set({ target: { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() }, replace: Set("p"), restart: Set() }, { target: { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() }, replace: Set(), restart: Set("p") }),
    MAX_REQUESTS = 1,
    CLIENT_MUTATIONS = Set(),
    MAX_CLIENT_CALLS = 0,
    USER_LIFECYCLE = Set(),
    MAX_USER_CALLS = 0,
    PROCESSING_FAILURES = Set(),
    MAX_HOOK_FAILURES = 1,
    MAX_CRASHES = 1,
    SETTLE_BEFORE_DIRECTIVE = true,
    SETTLE_MAY_EXPIRE = false,
    KEEP_ERASE_UNTIL_COMMIT = true,
    ERASE_JOURNALED = true,
    BIND_BEFORE_REPORT = true,
    DRAIN_ONLY_PROCESSING = true,
    ERASE_WAITS_FOR_CREATION = false
  ).*
}

// The current behavior with two directives in one request: finish_directives
// records the completions of a pass only when every directive of the pass
// succeeded.
// check: directive_batch invariant directiveRunsOnce violated -- CW-198 item 3: when a later directive of a pass fails, the completion of an earlier one that ran is not recorded, and it runs again
module directive_batch {
  import reconciliation(
    COMPONENTS = Set("p", "q"),
    EDGES = Set("pq"),
    SRC = Map("pq" -> "p"),
    DST = Map("pq" -> "q"),
    REQUIRED = Set("pq"),
    ORPHAN_PERMITTED = Set(),
    ACCEPTANCE_ONLY = Set(),
    INITIAL_STORE = { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() },
    INITIAL_GRAPH = { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() },
    INITIAL_RUNNING = true,
    INITIAL_STOPPED = Set(),
    INITIAL_FAILED = Set(),
    INITIAL_QUEUED = Set(),
    MANAGED = true,
    REQUESTS = Set({ target: { comps: Set("p", "q"), edges: Set("pq"), boundary: Set() }, replace: Set("p"), restart: Set("q") }),
    MAX_REQUESTS = 1,
    CLIENT_MUTATIONS = Set(),
    MAX_CLIENT_CALLS = 0,
    USER_LIFECYCLE = Set(),
    MAX_USER_CALLS = 0,
    PROCESSING_FAILURES = Set(),
    MAX_HOOK_FAILURES = 1,
    MAX_CRASHES = 0,
    SETTLE_BEFORE_DIRECTIVE = true,
    SETTLE_MAY_EXPIRE = false,
    KEEP_ERASE_UNTIL_COMMIT = true,
    ERASE_JOURNALED = true,
    BIND_BEFORE_REPORT = true,
    DRAIN_ONLY_PROCESSING = true,
    ERASE_WAITS_FOR_CREATION = false
  ).*
}

