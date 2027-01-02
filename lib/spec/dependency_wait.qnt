// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// Why a component waits: the findings of `graph_topology.qnt` and the states
// of `component_state.qnt`, on one graph.
//
// This model states a design, like the two models it joins. It imports
// `component_state` whole: every step of a component, of the graph and every
// request is that model's own action, apart from the two requests of a
// change that is applied as a whole (`requestAddWithChange` and
// `requestApplyChange`, added on 2026-12-20). So this model has no node
// that waits for its change, and W2 to W4 are not stated for one: W2 says
// that a component is Pending exactly when a finding holds its build, and
// such a node is Pending for a second reason. It adds no step and no state. It gives
// each component an entry of a graph definition, and at every state it asks
// `graph_topology` what it finds at each entry of the definition that the
// graph then has. The two models were written apart. This model checks that
// they agree on where a component waits and on what is said about it.
//
// What it describes:
// - W1. The lifecycle model takes three facts about the definition as
//   constants: which component takes input from which (INPUTS), which
//   connections do not fit (MISFITS), and which components are built with
//   the part that can go away (USES). They are what `graph_topology` finds:
//   - the whole definition is one that the graph accepts, and each of its
//     components can be built;
//   - USES are the components with a finding that holds their build while
//     the part is away, and the part changes no other finding;
//   - MISFITS are the connections with a finding that holds the start of
//     their subscriber, and each such finding is about one connection.
// - W2. A component that cannot be built is Pending. When nothing is in
//   progress, a component is Pending exactly when a finding holds its
//   build, the graph has no object of it, and no failed creation is on
//   record. A component with such a finding is Pending, or it is
//   CreationFailed and its failure stays on record, or its clean-up failed
//   and it still holds the part. At no time does a component with such a
//   finding start or run.
// - W3. A component that cannot start is Blocked. When nothing is in
//   progress, a component with a finding that holds its start is not started
//   and is not Stopped, which means "can start". A Blocked component has
//   such a finding. A producer that is in the graph and does not run, or
//   cannot be built, is not a finding and blocks nothing: the definition
//   finds nothing at its subscriber, and the subscriber can run.
// - W4. The two answers name the same problem. When nothing is in progress:
//   - a finding that holds the build of a component is in the lifecycle's
//     list as "resource absent" at that component, or as "clean-up failed"
//     at the component that still holds the part;
//   - "resource absent" is in the list only at a component with such a
//     finding;
//   - a Blocked component has "a connection does not fit" in the list
//     exactly when a finding holds its start and is about a producer that
//     is in the graph;
//   - a component with the finding "absent producer" has the cause "not in
//     the graph" at that producer;
//   - every component with a finding is held back by an entry of the list
//     of what needs fixing.
//
// The resource of the lifecycle model stands for the part that can go away:
// the stores of STORES_THAT_GO and the plugins of the kinds of
// PLUGINS_THAT_GO. The definition has the part while the resource is
// Created and the configuration owner has not removed it. From the request
// that removes it, the definition does not have it, and the lifecycle model
// still releases it: W2 and W4 state what holds in between.
//
// DrasiLib has the wait of a component as `DependencyWait`
// (lib/src/graph/component/lifecycle.rs). A component can wait for what it
// connects to: a component (by name or by ID), a port that a producer does not
// have, or the connection itself. It can wait for what its object is built
// with: a resource, a kind whose plugin is not installed, a need that the
// definition or a store does not meet, or a function of the program. A new
// node can also wait for its change (`ItsChange`). Most of these waits are
// made in lib/src/graph/engine/controller/dependencies.rs. The type of the
// component says which of its needs are not met and whether its function is
// absent (`TypeDescription::unmet_needs`, lib/src/graph/component_type.rs).
// Read in the code on 2027-01-01. The headers of the two models list where
// DrasiLib differs from the design.
//
// Abstracted away: everything that the two models leave out. The lifecycle
// model has one part that can go away, and it states a connection that does
// not fit by its two ends.
//
// Bounds: those of `component_state` (N, MAX_REQUESTS, MAX_FAULTS,
// RETRY_LIMIT), on a definition of N entries.
module dependency_wait {
  const N: int
  // The scope capabilities that the host provides (`graph_topology`).
  const HOST: Set[str]

  import graph_topology(
    COMPONENT_MENU = Set(), RESOURCE_MENU = Set(), HOST = HOST, PLUGINS_THAT_GO = Set(), MAX_CHANGES = 0
  ) as T from "./graph_topology"

  // The entry of each component in the definition.
  const ENTRY: int -> T::ComponentEntry
  // The stores and providers that the definition has all the time.
  const STORES: Set[T::ResourceEntry]
  // The stores and providers that the definition has only while the
  // resource of the lifecycle model is there.
  const STORES_THAT_GO: Set[T::ResourceEntry]
  // The kinds whose plugin is installed only while that resource is there.
  const PLUGINS_THAT_GO: Set[str]

  // The constants of the lifecycle model. W1 states what they must be.
  const INPUTS: Set[(int, int)]
  const MISFITS: Set[(int, int)]
  const USES: Set[int]
  const AUTO_START: Set[int]
  const RETRY_LIMIT: int
  const MAX_REQUESTS: int
  const MAX_FAULTS: int

  import component_state(
    N = N, INPUTS = INPUTS, MISFITS = MISFITS, USES = USES, AUTO_START = AUTO_START,
    RETRY_LIMIT = RETRY_LIMIT, WAYS = Set("Drain"), MAX_REQUESTS = MAX_REQUESTS, MAX_FAULTS = MAX_FAULTS
  ) as L from "./component_state"

  pure val COMPS: Set[int] = 0.to(N - 1)
  pure def entryOf(c: int): T::ComponentEntry = ENTRY.get(c)
  pure def nameOf(c: int): str = entryOf(c).name
  pure val NO_KINDS: Set[str] = Set()
  pure val NO_STORES: Set[T::ResourceEntry] = Set()
  pure val Build = "build"
  pure val Start = "start"

  // ------------------------------------------------------------------
  // The definition
  // ------------------------------------------------------------------

  pure val ENTRIES: Set[T::ComponentEntry] = COMPS.map(c => entryOf(c))
  // The whole definition: every component, store and plugin.
  pure val WHOLE: T::Graph = { components: ENTRIES, resources: STORES.union(STORES_THAT_GO), missing: NO_KINDS }
  // The whole definition while the part is away.
  pure val AWAY: T::Graph = { components: ENTRIES, resources: STORES, missing: PLUGINS_THAT_GO }

  pure def held(g: T::Graph, c: int, what: str): Set[T::Finding] =
    T::findingsAt(g, entryOf(c)).filter(f => f.holds == what)

  // The finding `f` at the component `c` is about its connection from `p`:
  // it names `p`.
  pure def aboutConnection(f: T::Finding, p: int, c: int): bool =
    not(T::ABOUT_A_RESOURCE.contains(f.problem)) and f.part == nameOf(p)

  def inGraph(c: int): bool = L::comp(c).state != L::NotInGraph
  // The configuration owner has the part in the definition.
  def partThere: bool = L::s.resource == L::Created and not(L::s.resourceLeaving)

  // The definition that the graph has now: the entry of each component
  // that is in the graph, the stores that stay, and the part while the
  // configuration owner has it there.
  def definition: T::Graph = {
    components: COMPS.filter(c => inGraph(c) and L::comp(c).retire != L::Removal).map(c => entryOf(c)),
    resources: if (partThere) STORES.union(STORES_THAT_GO) else STORES,
    missing: if (partThere) NO_KINDS else PLUGINS_THAT_GO,
  }

  // What `graph_topology` finds at a component now.
  def findingsOf(c: int): Set[T::Finding] = T::findingsAt(definition, entryOf(c))
  def holdsBuild(c: int): bool = findingsOf(c).exists(f => f.holds == Build)
  def holdsStart(c: int): bool = findingsOf(c).exists(f => f.holds == Start)
  // A finding holds the start and is about a producer that is in the graph.
  def doesNotFit(c: int): bool = findingsOf(c).exists(f => f.holds == Start and f.problem != T::AbsentProducer)

  // ------------------------------------------------------------------
  // State and steps: those of `component_state`
  // ------------------------------------------------------------------

  action init = all { L::init, T::init }

  action step = all {
    L::stepWithoutWholeChange,
    T::graph' = T::graph,
    T::before' = T::before,
    T::last' = T::last,
    T::changes' = T::changes,
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  // Nothing is in progress, and the instance is not shutting down.
  def atRest: bool = not(L::changing) and not(L::s.shutdown)

  // [W1] The constants of the lifecycle model are what `graph_topology`
  // finds for the definition.
  val lifecycleInputsMatchTheDefinition = and {
    COMPS.forall(a => COMPS.forall(b => nameOf(a) == nameOf(b) implies a == b)),
    T::refusals(WHOLE) == Set(),
    COMPS.forall(c => held(WHOLE, c, Build) == Set()),
    INPUTS == tuples(COMPS, COMPS).filter(pc => entryOf(pc._2).inputs.exists(k => k.producer == nameOf(pc._1))),
    COMPS.forall(c => entryOf(c).inputs.forall(k => COMPS.exists(p => nameOf(p) == k.producer))),
    USES == COMPS.filter(c => held(AWAY, c, Build) != Set()),
    COMPS.forall(c => held(AWAY, c, Start) == held(WHOLE, c, Start)),
    COMPS.forall(c => held(WHOLE, c, Start).forall(f => INPUTS.exists(pc => pc._2 == c and aboutConnection(f, pc._1, c)))),
    MISFITS == INPUTS.filter(pc => held(WHOLE, pc._2, Start).exists(f => aboutConnection(f, pc._1, pc._2))),
  }

  // [W2] A component that cannot be built does not start or run.
  val noStartWithoutTheParts = COMPS.forall(c => (inGraph(c) and holdsBuild(c)) implies not(L::isActive(L::comp(c).state)))

  // [W2] A component that cannot be built is Pending.
  val cannotBeBuiltIsPending = atRest implies COMPS.forall(c => inGraph(c) implies and {
    (L::comp(c).state == L::Pending) == (holdsBuild(c) and not(L::comp(c).object) and L::comp(c).state != L::CreationFailed),
    holdsBuild(c) implies or {
      Set(L::Pending, L::CreationFailed).contains(L::comp(c).state),
      L::comp(c).stalled and L::holders.contains(c),
    },
  })

  // [W3] A component that cannot start is Blocked.
  val cannotStartIsBlocked = atRest implies COMPS.forall(c => inGraph(c) implies and {
    holdsStart(c) implies (not(L::isActive(L::comp(c).state)) and L::comp(c).state != L::Stopped),
    L::comp(c).state == L::Blocked implies holdsStart(c),
  })

  // [W4] The lifecycle's list and the findings name the same problem.
  val listAndFindingsAgree = atRest implies COMPS.forall(c => inGraph(c) implies and {
    holdsBuild(c) implies or {
      L::problemsAt(c).contains(L::NoResource),
      L::causesOf(c).exists(k => k.problem == L::CleanUpHasFailed and L::holders.contains(k.root)),
    },
    L::problemsAt(c).contains(L::NoResource) implies holdsBuild(c),
    L::comp(c).state == L::Blocked implies (L::problemsAt(c).contains(L::DoesNotFit) == doesNotFit(c)),
    L::producersOf(c).forall(p =>
      findingsOf(c).exists(f => f.problem == T::AbsentProducer and f.part == nameOf(p))
        implies L::causesOf(c).exists(k => k.root == p and Set(L::NotAdded, L::CleanUpHasFailed).contains(k.problem))),
  })

  // [W4] Every component with a finding is held back by an entry of the
  // list of what needs fixing.
  val everyFindingIsInTheList = atRest implies COMPS.forall(c =>
    (inGraph(c) and findingsOf(c) != Set()) implies L::needsFixing.exists(k => L::heldBack(k).contains(c)))

  // ------------------------------------------------------------------
  // Things finish
  // ------------------------------------------------------------------

  // Each check here is about a whole run, and not about one state. It holds
  // for every run in which no step that the graph or a component can take
  // by itself stays untaken for ever. A request and a failure are not such
  // steps.
  action ownStep = all {
    L::ownStep,
    T::graph' = T::graph,
    T::before' = T::before,
    T::last' = T::last,
    T::changes' = T::changes,
  }

  // Nothing is left to fix: every component is in the graph and is to run,
  // the definition has no finding, and the list of what needs fixing is
  // empty.
  def nothingIsMissing: bool = and {
    not(L::s.shutdown), not(L::paused), L::needsFixing == Set(),
    COMPS.forall(c => inGraph(c) and L::comp(c).toRun and L::comp(c).retire == L::NoRetirement and findingsOf(c) == Set()),
  }
  def allRun: bool = COMPS.forall(c => L::comp(c).state == L::Running)

  // [W2, W3] Every wait ends once its cause is fixed. If the time comes
  // from which nothing is missing, the time comes from which every
  // component is Running: a component that was Pending for an absent part
  // is built, and one that was Blocked starts.
  temporal aWaitEndsWhenItsCauseIsFixed =
    weakFair(ownStep, (L::s, T::graph, T::before, T::last, T::changes)) implies
      (eventually(always(nothingIsMissing)) implies eventually(always(allRun)))

  // Witness: the same without the steps that are taken by themselves.
  temporal aWaitEndsWithNoStepTaken = eventually(always(nothingIsMissing)) implies eventually(always(allRun))

  // [W2, W3] The graph settles on a definition: whatever is absent, the
  // time comes when nothing is in progress, or a paused component waits
  // for a request.
  temporal theGraphSettles =
    weakFair(ownStep, (L::s, T::graph, T::before, T::last, T::changes)) implies
      always(eventually(not(L::changing) or L::paused))

  // ------------------------------------------------------------------
  // Witnesses
  // ------------------------------------------------------------------

  def atRestAt(c: int, state: str, problem: str): bool =
    atRest and L::comp(c).state == state and findingsOf(c).exists(f => f.problem == problem)

  // A component is Pending, and the finding is that its store is absent.
  val witnessNoPendingForAnAbsentStore = not(COMPS.exists(c => atRestAt(c, L::Pending, T::AbsentResource)))
  // A component is Pending, and the finding is that its plugin is not
  // installed.
  val witnessNoPendingForAMissingPlugin = not(COMPS.exists(c => atRestAt(c, L::Pending, T::PluginMissing)))
  // A component is Pending with a finding, and the list names another
  // component, which still holds the part: its clean-up failed.
  val witnessNoPendingBehindAHolder =
    not(atRest and COMPS.exists(c => L::comp(c).state == L::Pending and holdsBuild(c)
      and not(L::problemsAt(c).contains(L::NoResource))
      and L::causesOf(c).exists(k => k.root != c and k.problem == L::CleanUpHasFailed)))
  // A component has a finding that holds its build, and it has a failed
  // creation on record.
  val witnessNoCreationFailedWithAFinding =
    not(atRest and COMPS.exists(c => L::comp(c).state == L::CreationFailed and holdsBuild(c)))
  // A component is Blocked, and the finding is that its producer is absent.
  val witnessNoBlockedForAnAbsentProducer = not(COMPS.exists(c => atRestAt(c, L::Blocked, T::AbsentProducer)))
  // A component is Blocked while its producers run, and a finding says that
  // a connection does not fit.
  val witnessNoBlockedForAConnectionThatDoesNotFit =
    not(atRest and COMPS.exists(c => L::comp(c).state == L::Blocked and doesNotFit(c)
      and L::producersOf(c).forall(p => L::comp(p).state == L::Running)))
  // A component is Running and the definition finds nothing at it, while
  // its producer cannot be built.
  val witnessNoRunningBehindAProducerThatCannotBeBuilt =
    not(atRest and COMPS.exists(c => L::comp(c).state == L::Running and findingsOf(c) == Set()
      and L::producersOf(c).exists(p => L::comp(p).state == L::Pending and holdsBuild(p))))
  // Every component runs, and the definition finds nothing.
  val witnessNoGraphRunsWithoutFindings =
    not(COMPS.forall(c => L::comp(c).state == L::Running and findingsOf(c) == Set()))
}

// The example of the notes: `orders`, a source, `big-orders`, a query that
// keeps its state on the store `disk`, and `email`, a reaction. The store
// can go away. Without it `big-orders` is Pending, and `email` can run.
// check: dependency_wait_store invariant lifecycleInputsMatchTheDefinition holds
// check: dependency_wait_store invariant noStartWithoutTheParts holds
// check: dependency_wait_store invariant cannotBeBuiltIsPending holds
// check: dependency_wait_store invariant cannotStartIsBlocked holds
// check: dependency_wait_store invariant listAndFindingsAgree holds
// check: dependency_wait_store invariant everyFindingIsInTheList holds
// check: dependency_wait_store invariant witnessNoPendingForAnAbsentStore violated -- witness
// check: dependency_wait_store invariant witnessNoCreationFailedWithAFinding violated -- witness
// check: dependency_wait_store invariant witnessNoBlockedForAnAbsentProducer violated -- witness
// check: dependency_wait_store invariant witnessNoRunningBehindAProducerThatCannotBeBuilt violated -- witness: `big-orders` is Pending without the store, and `email` is Running
// check: dependency_wait_store invariant witnessNoGraphRunsWithoutFindings violated -- witness
// check: dependency_wait_store temporal aWaitEndsWhenItsCauseIsFixed holds
// check: dependency_wait_store temporal theGraphSettles holds
// check: dependency_wait_store temporal aWaitEndsWithNoStepTaken violated -- witness: the store is there again, and no step is taken
module dependency_wait_store {
  import dependency_wait(
    N = 3,
    HOST = Set(),
    ENTRY = Map(
      0 -> { name: "orders", kind: "source", mode: "volatile", inputs: Set(), slots: Set() },
      1 -> { name: "big-orders", kind: "query", mode: "volatile", inputs: Set({ producer: "orders", output: "out", input: "in" }), slots: Set({ slot: "processing", resource: "disk" }) },
      2 -> { name: "email", kind: "reaction", mode: "plain", inputs: Set({ producer: "big-orders", output: "out", input: "in" }), slots: Set() }
    ),
    STORES = Set(),
    STORES_THAT_GO = Set({ name: "disk", kind: "memoryStore" }),
    PLUGINS_THAT_GO = Set(),
    INPUTS = Set((0, 1), (1, 2)),
    MISFITS = Set(),
    USES = Set(1),
    AUTO_START = Set(0, 1, 2),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 2,
    MAX_FAULTS = 1
  ).*
}

// `orders` and `email`, a reaction whose plugin can go away. Without the
// plugin `email` is Pending.
// check: dependency_wait_plugin invariant lifecycleInputsMatchTheDefinition holds
// check: dependency_wait_plugin invariant noStartWithoutTheParts holds
// check: dependency_wait_plugin invariant cannotBeBuiltIsPending holds
// check: dependency_wait_plugin invariant cannotStartIsBlocked holds
// check: dependency_wait_plugin invariant listAndFindingsAgree holds
// check: dependency_wait_plugin invariant everyFindingIsInTheList holds
// check: dependency_wait_plugin invariant witnessNoPendingForAMissingPlugin violated -- witness
// check: dependency_wait_plugin invariant witnessNoBlockedForAnAbsentProducer violated -- witness
// check: dependency_wait_plugin invariant witnessNoGraphRunsWithoutFindings violated -- witness
// check: dependency_wait_plugin temporal aWaitEndsWhenItsCauseIsFixed holds
// check: dependency_wait_plugin temporal theGraphSettles holds
module dependency_wait_plugin {
  import dependency_wait(
    N = 2,
    HOST = Set(),
    ENTRY = Map(
      0 -> { name: "orders", kind: "source", mode: "volatile", inputs: Set(), slots: Set() },
      1 -> { name: "email", kind: "reaction", mode: "plain", inputs: Set({ producer: "orders", output: "out", input: "in" }), slots: Set() }
    ),
    STORES = Set(),
    STORES_THAT_GO = Set(),
    PLUGINS_THAT_GO = Set("reaction"),
    INPUTS = Set((0, 1)),
    MISFITS = Set(),
    USES = Set(1),
    AUTO_START = Set(0, 1),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 3,
    MAX_FAULTS = 1
  ).*
}

// One store with two users: `orders`, a source that keeps what it admitted
// on `disk`, and `big-orders`, a query that keeps its state there. When the
// store goes and the clean-up of `big-orders` fails, `orders` is Pending
// with the finding "absent resource", and the list names the clean-up of
// `big-orders`.
// check: dependency_wait_shared invariant lifecycleInputsMatchTheDefinition holds
// check: dependency_wait_shared invariant noStartWithoutTheParts holds
// check: dependency_wait_shared invariant cannotBeBuiltIsPending holds
// check: dependency_wait_shared invariant cannotStartIsBlocked holds
// check: dependency_wait_shared invariant listAndFindingsAgree holds
// check: dependency_wait_shared invariant everyFindingIsInTheList holds
// check: dependency_wait_shared invariant witnessNoPendingForAnAbsentStore violated -- witness
// check: dependency_wait_shared invariant witnessNoPendingBehindAHolder violated -- witness: the producer waits for the store that its subscriber still holds
// check: dependency_wait_shared invariant witnessNoGraphRunsWithoutFindings violated -- witness
// check: dependency_wait_shared temporal aWaitEndsWhenItsCauseIsFixed holds
// check: dependency_wait_shared temporal theGraphSettles holds
module dependency_wait_shared {
  import dependency_wait(
    N = 2,
    HOST = Set("stableComponentIds"),
    ENTRY = Map(
      0 -> { name: "orders", kind: "source", mode: "admitted", inputs: Set(), slots: Set({ slot: "admission", resource: "disk" }) },
      1 -> { name: "big-orders", kind: "query", mode: "volatile", inputs: Set({ producer: "orders", output: "out", input: "in" }), slots: Set({ slot: "processing", resource: "disk" }) }
    ),
    STORES = Set(),
    STORES_THAT_GO = Set({ name: "disk", kind: "durableStore" }),
    PLUGINS_THAT_GO = Set(),
    INPUTS = Set((0, 1)),
    MISFITS = Set(),
    USES = Set(0, 1),
    AUTO_START = Set(0, 1),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 3,
    MAX_FAULTS = 2
  ).*
}

// A connection that the graph accepts and that does not fit: `email` reads
// the output `alerts` of `orders`, and `orders` has no such output. `email`
// is Blocked while `orders` runs.
// check: dependency_wait_misfit invariant lifecycleInputsMatchTheDefinition holds
// check: dependency_wait_misfit invariant noStartWithoutTheParts holds
// check: dependency_wait_misfit invariant cannotBeBuiltIsPending holds
// check: dependency_wait_misfit invariant cannotStartIsBlocked holds
// check: dependency_wait_misfit invariant listAndFindingsAgree holds
// check: dependency_wait_misfit invariant everyFindingIsInTheList holds
// check: dependency_wait_misfit invariant witnessNoBlockedForAnAbsentProducer violated -- witness
// check: dependency_wait_misfit invariant witnessNoBlockedForAConnectionThatDoesNotFit violated -- witness
// check: dependency_wait_misfit temporal aWaitEndsWhenItsCauseIsFixed holds
// check: dependency_wait_misfit temporal theGraphSettles holds
module dependency_wait_misfit {
  import dependency_wait(
    N = 2,
    HOST = Set(),
    ENTRY = Map(
      0 -> { name: "orders", kind: "source", mode: "volatile", inputs: Set(), slots: Set() },
      1 -> { name: "email", kind: "reaction", mode: "plain", inputs: Set({ producer: "orders", output: "alerts", input: "in" }), slots: Set() }
    ),
    STORES = Set(),
    STORES_THAT_GO = Set(),
    PLUGINS_THAT_GO = Set(),
    INPUTS = Set((0, 1)),
    MISFITS = Set((0, 1)),
    USES = Set(),
    AUTO_START = Set(0, 1),
    RETRY_LIMIT = 1,
    MAX_REQUESTS = 2,
    MAX_FAULTS = 1
  ).*
}
