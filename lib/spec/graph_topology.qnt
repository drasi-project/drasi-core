// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// Graph topology: what a graph is made of, what can connect to what, how
// what one part requires is matched against what another part provides,
// what a change of the graph may do, and what the graph reports about a
// definition and about itself.
//
// The matching rules are DrasiLib's own, read from its code. What a change
// may do and what the graph reports are a design. The design follows three
// decisions: any component can be removed, a component waits for a part
// that is absent or that does not fit, and the graph can always say what is
// wrong (`component_state.qnt`). DrasiLib differs from it today (see "Where
// DrasiLib differs today").
//
// What it describes:
// - The parts: components with a role (`ComponentRole`), ports with a
//   direction and a kind (`PortDirection`, `PortKind`), connections from an
//   output port to an input port through a pipe (`PipeKind`), resources with
//   a role (`ResourceRole`: state store, secret store, identity provider),
//   and slots that bind a component to a resource.
// - Which ports a role has (`validate_role`,
//   lib/src/graph/engine/validation.rs).
// - Claims: a capability at a site (`Claim`, `Site`,
//   components/contracts/src/component/capability.rs). A kind publishes four
//   lists (`KindCapabilities`: provides, mayProvide, requires, mayRequire)
//   and an instance declares claims within them (`InstanceDeclaration`).
// - The laws: what a provided claim implies (`provided_closure`).
// - The three places a requirement is matched: an input against the
//   producer's output and the connection (`connection_provides`,
//   `match_input`, `check_edge`), a slot against the resource bound to it
//   (`check_dependency`), and the component against its scope
//   (`match_scope`, `environment`), all in components/contracts/src/component.
// - The connections have no cycle (`dependency_order`, validation.rs).
// - Changes: a component or a resource is added, updated or removed. The
//   graph's check accepts or refuses each change as a whole.
// - The answer to a change, to a definition that is only validated, and to
//   the question of what needs fixing in the graph.
//
// The design for a changing graph:
// - T1. The check refuses a change only for a fault of the entry that the
//   change applies, and only for a fault that this entry decides: a kind or
//   setting that does not exist, a slot that the kind does not have, a
//   required slot that is not bound, a connection whose own end is wrong
//   (an input port that the kind does not have, a pipe that does not suit
//   the port, a `qos` pipe without a store, a limit on a pipe that cannot
//   have one), a connection that does not state how its subscriber catches
//   up, or states a way that the kind does not list for its input, an input
//   that must deliver each change once through a pipe that can drop a
//   change, a scope requirement that only the host can meet, or a
//   connection that closes a cycle. A change is also refused when an entry
//   that it adds or updates names a kind whose plugin is not installed. A
//   refused change changes nothing. No change is refused for what another
//   component requires.
// - T2. A part that is absent, or that is present and does not fit, is
//   never a fault. The component that has the requirement waits, and a
//   finding says why. A component that waits for a resource or for its
//   scope cannot be built (Pending in `component_state`). A component that
//   waits for a producer, for a pipe's store or for a path cannot start
//   (Blocked). The producer of a component that waits is not held back.
//   A plugin that goes away after its entries were accepted, or that is
//   missing when the process starts again, is such an absent part. Its
//   components cannot be built, a finding names the kind, and the other
//   components are not held back. Nothing is refused: no entry changed. The
//   definition as it is stored would be refused if it were applied as a new
//   one.
// - T3. A removal is never refused.
// - T4. A requirement is matched again whenever a part that decides it
//   changes, with the same rules.
// - T5. A guarantee holds along a whole path. An input that must deliver
//   each change once waits while a connection on a path into it can lose a
//   step. There are three ways. Its pipe can drop a change. Its pipe states
//   a limit, after which it cuts its subscriber off (`changing_graph.qnt`,
//   rule C4), and the connection does not catch up by a replay. Or the
//   connection does not catch up in full after a stop: it states a
//   starting state, changes only, or a pipe that keeps the changes in
//   memory only. The finding names that connection. A starting state at a
//   component's first start comes through its bootstrap connection and is
//   no such loss. The input's own connection is not a wait: the entry alone
//   decides it, so a pipe there that can drop a change is a fault (T1), as
//   a way to catch up that is not in full is (T6).
// - T6. Every data connection states how its subscriber catches up after it
//   missed changes (`data_flow.qnt`, rule F5): by a replay, by a starting
//   state, because the pipe keeps the changes in memory, because the pipe
//   persists them, or by the stated choice to follow changes only. The
//   author of a component lists the ways that each input of its kind can
//   use, and the author of the graph picks one of them for each connection.
//   The check refuses a connection that states none, or one that the kind
//   does not list. An input that must deliver each change once states a
//   replay or a pipe that persists the changes, and a replay when its pipe
//   has a limit. A subscriber waits while its producer and its pipe do not
//   give the way that its connection states. So a producer never waits for
//   its subscribers before it starts.
//
// The design for what the graph reports:
// - D1. Every reason why a component cannot be built or cannot start is a
//   finding. A component without a finding has everything that the parts of
//   the graph must give it.
// - D2. A finding names the component that waits, what is wrong, the other
//   part, and what that part must provide and does not. It says whether the
//   component cannot be built or cannot start.
// - D3. A finding names every part that decides it. It comes and goes only
//   with a change of the component it is at, of a part it names or, for a
//   path, of a component on that path.
// - V1. Validation is the check without the change. `validate` answers from
//   the graph and the proposed graph alone: whether the change is accepted,
//   the faults of a refused change, and the findings that an accepted
//   change makes and clears. An apply gives the same answer. A whole
//   definition is validated against the empty graph.
// - V2. "What needs fixing" is the same function: the findings of the graph
//   as it is. The states and failures of the components are in
//   `component_state.qnt`.
//
// Where DrasiLib differs today (docs/reference/capabilities.md, "When checks
// run" and "Connection rules"):
// - A graph definition that names an absent secret store is refused (rule
//   R3), and so is one whose scope lacks `secrets` or `identity` (M1.k,
//   M1.l). The design makes these wait. An absent producer of an input, an
//   absent bootstrap provider, an absent state store (of a component, an
//   admission journal, a pipe or the defaults) and an absent identity
//   provider make the component wait, as T2 says
//   (`ComponentRecord::awaiting`, components/contracts; `resolve_waits`,
//   lib/src/definition/compile.rs).
// - A removal of a component is not refused for what a reader requires: a
//   definition, a merge, `Request::removal`, `remove_component` and a host's
//   change leave each reader waiting for the removed name, as T3 says
//   (`without_removals`, lib/src/management/runtime/apply.rs;
//   `waiting_readers`, lib/src/management/runtime/hosted.rs). These
//   removals are still refused: a host's removal of a store or provider that
//   one of its components uses (`compile_host`, runtime/hosted.rs); a
//   removal whose reader has no entry, which is an object that the program
//   supplied (`without_removals`; `waiting_readers`); and a removal through
//   the graph's own interface, which follows a removal policy
//   (`RemovalPolicy`, lib/src/graph/component/lifecycle.rs;
//   `remove_owned_with`, lib/src/graph/runtime/configuration.rs).
// - A graph definition with a mismatch between present parts is refused
//   (M1, check point 1). A mismatch found at binding does not refuse the
//   change: the edge is `BindingState::Failed` and the subscriber carries a
//   terminal Binding failure (`GraphError::Incompatible`,
//   lib/src/graph/engine/error.rs). The design never refuses for a
//   mismatch, and shows it as a wait with a finding, not as a failure.
// - A path is checked only for a component that declares `recovery` (M1.f).
//   An input that requires `exactlyOnceDelivery` is matched against its own
//   connection only (`match_input`). When that connection's pipe can drop a
//   change, the definition check refuses the definition at the input's
//   `pipe` (`inputs` and `connection_lossy`,
//   lib/src/definition/compatibility.rs), as T1 does. It does so while the
//   producer is in the definition; T1 does so also while it is absent.
// - A `qos` pipe states its retention: `backpressure`, or `pruneOldest`,
//   which drops (capabilities.md). It has no limit after which it cuts one
//   subscriber off.
// - A connection does not state how its subscriber catches up, and a kind
//   does not list the ways that its inputs can use. A component
//   may start after its subscribers (`Wait::StartsAfterSubscribers`), and a
//   subscriber that commits its progress and can catch up in no way is
//   refused when the connection is bound (`CatchUpUnavailable`,
//   lib/AGENTS.md).
// - Validation: `DrasiLib::preview` and `DrasiLib::validate`
//   (lib/src/lib_core/api.rs) compile and check a definition without storing
//   it. `preview` answers with the change, or with a `DefinitionError` that
//   lists each problem at its place in the definition (`DefinitionIssue`:
//   location, message, rule; lib/src/definition/error.rs). `validate`
//   answers with the same list (`Validation::faults`,
//   lib/src/management/request.rs). `apply` and `preview` also answer with
//   the findings: what waits after the change, and what the change makes
//   and clears (`Findings`, lib/src/management/findings.rs). `validate`
//   answers with what would wait (`Validation::will_wait`). A finding is
//   given only for a part that is absent (`Problem::NotInGraph`,
//   `Problem::ResourceMissing`, lib/src/status.rs): a mismatch between
//   present parts is a refusal or a failure, as said above. `validate`
//   checks the definition as a whole apply to the instance as it is
//   (`Request::replace`), not against the empty graph.
// - What needs fixing: `DrasiLib::needs_fixing` (lib/src/lib_core/api.rs)
//   lists each problem with the component that has it, the components that
//   it holds back and the fix (`Cause`, `Problem`, lib/src/status.rs). For a
//   part that is absent it names the part. For a connection that does not
//   fit it gives the failure's text (`Problem::DoesNotFit`), not the part
//   and what the part must provide. Each component's observation lists what
//   it waits for (`ObservedComponent::waiting_for`, `DependencyWait`: a
//   component, a resource, a factory, a connection or a stream;
//   lifecycle.rs) and its failure.
//
// Abstracted away:
// - The capability set is a part of DrasiLib's 23 entries: the ones that
//   decide the catalogue below. `atomicCommit`, `rankedEventOrder`,
//   `transactions`, `temporaryStorage`, `childInstanceIsolation` and
//   `reconstructible` are left out.
// - A component's declaration is fixed by its kind and one setting (its
//   mode). In DrasiLib `declare` also sees the claims of the bound
//   resources.
// - The catalogue stands for DrasiLib's standard kinds (capabilities.md,
//   "Standard kinds"): `source` for a network source with or without
//   `admission`, `query` for a stateful continuous model, `reaction` for a
//   reaction that claims nothing, `deliveryReaction` for a delivery
//   reaction, `procedureReaction` for a stored-procedure reaction. Each kind
//   has at most one port of each sort. The journal store of an admitted
//   source is folded into its `admission` slot.
// - The catalogue is fixed. A kind that is not in it is refused. A kind
//   that is in it can lose its plugin and get it back (`missing`).
//   DrasiLib lets a component wait for a kind whose factory is not
//   registered yet, also when the component is new (`DependencyWait::Factory`,
//   lib/src/graph/component/lifecycle.rs and
//   lib/src/graph/engine/controller/dependencies.rs). The design refuses
//   the new one and lets the accepted one wait.
// - The other findings of a component whose plugin is missing, and of its
//   subscribers, are made from the catalogue as if the plugin were there.
//   DrasiLib cannot ask a plugin that is not loaded what its component
//   requires.
// - What each pipe kind provides is taken from capabilities.md, "Connection
//   rules". Which terms each pipe provider reports was not read in the code.
// - A bootstrap connection is matched only by its port kind. Bootstrap
//   pairing (R2), a shared `qos` channel (R6), admission journals (R5), a
//   plugin's own rules (R7), recovery paths (M1.f, `recovery_chain.qnt`),
//   fingerprints, isolation groups and IDs are not modelled.
// - T5 does not ask anything of the source's own reading of its outside
//   system, and it does not ask that every component on the path keeps its
//   state.
// - A `qos` pipe keeps changes for its subscribers on any store. On a store
//   without `persistence` it keeps them only while the process lives: a
//   connection that states "kept in memory" needs no more, and one that
//   states "persisted" needs a store with `persistence`. No model has a
//   restart of the process, so the difference shows only in what each way
//   is accepted for.
// - The place of a fault or a finding in a definition's text, and the words
//   of a message.
// - Binding itself (`BindingState`) and the lifecycle of a resource.
//
// Bounds: the entries a change may apply (COMPONENT_MENU, RESOURCE_MENU) and
// MAX_CHANGES changes, fixed by the instances at the end of the file.
module graph_topology {
  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  type Capability = str
  // A capability at a site of the component that claims it. `where` is
  // "component", "input", "output" or "slot"; `name` names the port or slot.
  type Claim = { cap: Capability, where: str, name: str }
  type Port = { name: str, direction: str, kind: str }
  type Kind = {
    role: str,
    ports: Set[Port],
    // The ways to catch up that the data inputs of the kind can use (T6).
    catchUps: Set[str],
    slots: Set[str],
    provides: Set[Claim],
    mayProvide: Set[Claim],
    requires: Set[Claim],
    mayRequire: Set[Claim],
  }
  type Declaration = { known: bool, provides: Set[Claim], requires: Set[Claim] }
  // An input of a subscriber: the producer's output port, the subscriber's
  // input port, the pipe between them, the store of a `qos` pipe, how the
  // subscriber catches up after it missed changes, and whether the pipe
  // states a limit after which it cuts the subscriber off.
  type Connection = { producer: str, output: str, input: str, pipe: str, store: str, catchUp: str, limit: bool }
  type Binding = { slot: str, resource: str }
  type ComponentEntry = { name: str, kind: str, mode: str, inputs: Set[Connection], slots: Set[Binding] }
  type ResourceEntry = { name: str, kind: str }
  // `missing` is the set of kinds whose plugin is not installed now.
  type Graph = { components: Set[ComponentEntry], resources: Set[ResourceEntry], missing: Set[str] }
  // A fault of an entry, and the component whose entry has it.
  type Refusal = { rule: str, at: str }
  // Why a component of the graph waits (D2). `at` is the component that
  // waits. `problem` says what is wrong. `part` is the other part that the
  // problem names: a producer, a store or a resource; for a path it is the
  // subscriber of the connection that can drop a change; for a scope
  // capability it is empty. `via` is the store of the connection's pipe,
  // when the problem also depends on that store. `needs` is what the part
  // must provide and does not: a capability, an output port or a way to
  // catch up. It is empty when the part is absent. `holds` says what the
  // component cannot do: "build" or "start".
  type Finding = { at: str, problem: str, part: str, via: str, needs: str, holds: str }
  // The answer to a change (V1): whether it is accepted, the faults of a
  // refused change, and the findings that an accepted change makes and
  // clears.
  type Answer = { accepted: bool, refused: Set[Refusal], made: Set[Finding], cleared: Set[Finding] }
  type Change = { op: str, part: str, name: str, existed: bool, answer: Answer }

  // ------------------------------------------------------------------
  // Constants
  // ------------------------------------------------------------------

  const COMPONENT_MENU: Set[ComponentEntry]
  const RESOURCE_MENU: Set[ResourceEntry]
  // The scope capabilities the host provides.
  const HOST: Set[Capability]
  // The kinds whose plugin can go away and return.
  const PLUGINS_THAT_GO: Set[str]
  const MAX_CHANGES: int

  // ------------------------------------------------------------------
  // Names, as DrasiLib writes them
  // ------------------------------------------------------------------

  pure val RestartableOutput = "restartableOutput"
  pure val OutputIdentityVolatile = "outputIdentity(volatile)"
  pure val OutputIdentityDurable = "outputIdentity(durable)"
  pure val Replay = "replay"
  pure val StartingState = "startingState"
  pure val ExactlyOnceDelivery = "exactlyOnceDelivery"
  pure val FifoPerStream = "fifoPerStream"
  pure val Backpressure = "backpressure"
  pure val ExplicitAcknowledgement = "explicitAcknowledgement"
  pure val RetainedHistory = "retainedHistory"
  pure val Persistence = "persistence"
  pure val IndexedState = "indexedState"
  pure val KeyValueState = "keyValueState"
  pure val StableComponentIds = "stableComponentIds"
  pure val ConfigurationPersistence = "configurationPersistence"
  pure val Secrets = "secrets"
  pure val Identity = "identity"

  // The capabilities that an input requires of the producer's output itself.
  pure val OF_THE_OUTPUT = Set(OutputIdentityVolatile, OutputIdentityDurable, StartingState, Replay)
  // The scope capabilities, and those among them that a resource of the
  // graph provides. The others come from the host only.
  pure val SCOPE = Set(StableComponentIds, ConfigurationPersistence, Secrets, Identity)
  pure val FROM_A_RESOURCE = Set(Secrets, Identity)

  pure val Component = "component"
  pure val Input = "input"
  pure val Output = "output"
  pure val Slot = "slot"
  pure val Data = "data"
  pure val Bootstrap = "bootstrap"

  pure val Source = "source"
  pure val ContinuousModel = "continuousModel"
  pure val Reaction = "reaction"
  pure val BootstrapProvider = "bootstrapProvider"

  pure val Bounded = "bounded"
  pure val Broadcast = "broadcast"
  pure val Qos = "qos"
  // The state lane of a bootstrap connection.
  pure val Lane = "lane"

  // The ways a subscriber catches up (T6).
  pure val ByReplay = "replay"
  pure val ByStartingState = "startingState"
  pure val KeptInMemory = "keptInMemory"
  pure val PersistedByPipe = "persistedByPipe"
  pure val ChangesOnly = "changesOnly"
  pure val CATCH_UPS = Set(ByReplay, ByStartingState, KeptInMemory, PersistedByPipe, ChangesOnly)
  // The ways that give the subscriber every change it missed, also across a
  // restart of the process.
  pure val FULL_CATCH_UPS = Set(ByReplay, PersistedByPipe)
  // What a connection on a path must do and does not, in a finding.
  pure val FullCatchUp = "replay or persistedByPipe"

  pure val MemoryStore = "memoryStore"
  pure val DurableStore = "durableStore"
  pure val IdentityProvider = "identityProvider"
  pure val SecretStore = "secretStore"

  pure def own(cap: Capability): Claim = { cap: cap, where: Component, name: "" }
  pure def onInput(cap: Capability, port: str): Claim = { cap: cap, where: Input, name: port }
  pure def onOutput(cap: Capability, port: str): Claim = { cap: cap, where: Output, name: port }
  pure def onSlot(cap: Capability, slot: str): Claim = { cap: cap, where: Slot, name: slot }
  pure def port(name: str, direction: str, kind: str): Port = { name: name, direction: direction, kind: kind }

  // ------------------------------------------------------------------
  // The catalogue of kinds
  // ------------------------------------------------------------------

  pure val NO_CLAIMS: Set[Claim] = Set()
  pure val NO_PORTS: Set[Port] = Set()
  pure val NO_SLOTS: Set[str] = Set()
  pure val NO_CATCH_UPS: Set[str] = Set()

  pure def kindOf(kind: str): Kind =
    if (kind == "source") {
      role: Source,
      ports: Set(port("out", Output, Data)),
      catchUps: NO_CATCH_UPS,
      slots: Set("admission"),
      provides: Set(onOutput(OutputIdentityVolatile, "out")),
      mayProvide: Set(onOutput(RestartableOutput, "out"), onOutput(OutputIdentityDurable, "out"),
        onOutput(Replay, "out"), own(Persistence)),
      requires: NO_CLAIMS,
      mayRequire: Set(onSlot(Persistence, "admission"), onSlot(IndexedState, "admission"), own(StableComponentIds)),
    } else if (kind == "query") {
      role: ContinuousModel,
      ports: Set(port("in", Input, Data), port("out", Output, Data), port("seed", Input, Bootstrap)),
      catchUps: CATCH_UPS,
      slots: Set("processing"),
      provides: Set(onOutput(StartingState, "out")),
      mayProvide: Set(onOutput(RestartableOutput, "out"), onOutput(OutputIdentityVolatile, "out"),
        onOutput(OutputIdentityDurable, "out"), onOutput(Replay, "out"), own(Persistence)),
      requires: Set(onSlot(IndexedState, "processing")),
      mayRequire: Set(onInput(RestartableOutput, "in"), onSlot(Persistence, "processing"), own(StableComponentIds)),
    } else if (kind == "reaction") {
      role: Reaction,
      ports: Set(port("in", Input, Data)),
      catchUps: CATCH_UPS,
      slots: NO_SLOTS,
      provides: NO_CLAIMS, mayProvide: NO_CLAIMS, requires: NO_CLAIMS, mayRequire: NO_CLAIMS,
    } else if (kind == "deliveryReaction") {
      role: Reaction,
      ports: Set(port("in", Input, Data)),
      catchUps: FULL_CATCH_UPS,
      slots: Set("delivery"),
      provides: NO_CLAIMS,
      mayProvide: NO_CLAIMS,
      requires: Set(onInput(ExactlyOnceDelivery, "in"), onSlot(Persistence, "delivery"), onSlot(KeyValueState, "delivery")),
      mayRequire: NO_CLAIMS,
    } else if (kind == "procedureReaction") {
      role: Reaction,
      ports: Set(port("in", Input, Data)),
      // It acts on each change: it cannot use a starting state, and its
      // author does not let it follow changes only.
      catchUps: Set(ByReplay, KeptInMemory, PersistedByPipe),
      slots: Set("delivery"),
      provides: NO_CLAIMS,
      mayProvide: NO_CLAIMS,
      requires: Set(own(StableComponentIds), onSlot(Persistence, "delivery"), onSlot(KeyValueState, "delivery")),
      mayRequire: Set(onInput(OutputIdentityVolatile, "in"), onInput(ExactlyOnceDelivery, "in"), own(Identity)),
    } else if (kind == "bootstrapProvider") {
      role: BootstrapProvider,
      ports: Set(port("state", Output, Bootstrap)),
      catchUps: NO_CATCH_UPS,
      slots: NO_SLOTS,
      provides: NO_CLAIMS, mayProvide: NO_CLAIMS, requires: NO_CLAIMS, mayRequire: NO_CLAIMS,
    } else {
      role: "",
      ports: NO_PORTS,
      catchUps: NO_CATCH_UPS,
      slots: NO_SLOTS,
      provides: NO_CLAIMS, mayProvide: NO_CLAIMS, requires: NO_CLAIMS, mayRequire: NO_CLAIMS,
    }

  pure val KINDS = Set("source", "query", "reaction", "deliveryReaction", "procedureReaction", "bootstrapProvider")

  // What an instance of a kind declares in one mode: every claim of the
  // kind's `provides` and `requires`, and the claims of `mayProvide` and
  // `mayRequire` that the mode turns on.
  pure def turnedOn(kind: str, mode: str): { known: bool, provides: Set[Claim], requires: Set[Claim] } =
    if (kind == "source" and mode == "volatile")
      { known: true, provides: NO_CLAIMS, requires: NO_CLAIMS }
    else if (kind == "source" and mode == "admitted")
      { known: true,
        provides: Set(onOutput(RestartableOutput, "out"), onOutput(OutputIdentityDurable, "out"),
          onOutput(Replay, "out"), own(Persistence)),
        requires: Set(onSlot(Persistence, "admission"), onSlot(IndexedState, "admission"), own(StableComponentIds)) }
    else if (kind == "query" and mode == "volatile")
      { known: true, provides: Set(onOutput(OutputIdentityVolatile, "out")), requires: NO_CLAIMS }
    else if (kind == "query" and mode == "persistent")
      { known: true,
        provides: Set(onOutput(RestartableOutput, "out"), onOutput(OutputIdentityVolatile, "out"),
          onOutput(OutputIdentityDurable, "out"), onOutput(Replay, "out"), own(Persistence)),
        requires: Set(onInput(RestartableOutput, "in"), onSlot(Persistence, "processing"), own(StableComponentIds)) }
    else if (kind == "reaction" and mode == "plain")
      { known: true, provides: NO_CLAIMS, requires: NO_CLAIMS }
    else if (kind == "deliveryReaction" and mode == "delivery")
      { known: true, provides: NO_CLAIMS, requires: NO_CLAIMS }
    else if (kind == "procedureReaction" and mode == "atLeastOnce")
      { known: true, provides: NO_CLAIMS, requires: Set(onInput(OutputIdentityVolatile, "in")) }
    else if (kind == "procedureReaction" and mode == "identity")
      { known: true, provides: NO_CLAIMS, requires: Set(onInput(ExactlyOnceDelivery, "in"), own(Identity)) }
    else if (kind == "bootstrapProvider" and mode == "plain")
      { known: true, provides: NO_CLAIMS, requires: NO_CLAIMS }
    else
      { known: false, provides: NO_CLAIMS, requires: NO_CLAIMS }

  pure val MODES = Set("volatile", "admitted", "persistent", "plain", "delivery", "atLeastOnce", "identity")

  pure def declared(kind: str, mode: str): Declaration = {
    val on = turnedOn(kind, mode)
    { known: on.known,
      provides: if (on.known) kindOf(kind).provides.union(on.provides) else NO_CLAIMS,
      requires: if (on.known) kindOf(kind).requires.union(on.requires) else NO_CLAIMS }
  }

  // What a resource of a kind provides, at the resource itself.
  pure def resourceProvides(kind: str): Set[Capability] =
    if (kind == MemoryStore) Set(IndexedState, KeyValueState)
    else if (kind == DurableStore) Set(IndexedState, KeyValueState, Persistence)
    else if (kind == IdentityProvider) Set(Identity)
    else if (kind == SecretStore) Set(Secrets)
    else Set()

  // ------------------------------------------------------------------
  // The laws and the three matches
  // ------------------------------------------------------------------

  // `provided_closure`: a durable output identity is also a volatile one and
  // a restartable output; `configurationPersistence` gives stable IDs.
  pure def closure(claims: Set[Claim]): Set[Claim] =
    claims
      .union(claims.filter(c => c.cap == OutputIdentityDurable).map(c => { ...c, cap: OutputIdentityVolatile }))
      .union(claims.filter(c => c.cap == OutputIdentityDurable).map(c => { ...c, cap: RestartableOutput }))
      .union(claims.filter(c => c.cap == ConfigurationPersistence).map(c => { ...c, cap: StableComponentIds }))

  pure def named(g: Graph, name: str): Set[ComponentEntry] = g.components.filter(e => e.name == name)
  pure def present(g: Graph, name: str): bool = g.components.exists(e => e.name == name)
  pure def resourcePresent(g: Graph, name: str): bool = g.resources.exists(r => r.name == name)
  pure def resourceClaims(g: Graph, name: str): Set[Capability] =
    g.resources.filter(r => r.name == name).map(r => resourceProvides(r.kind)).flatten()

  // What the producer provides at one output port, with the laws applied.
  pure def outputProvides(g: Graph, producer: str, output: str): Set[Capability] =
    named(g, producer)
      .map(e => closure(declared(e.kind, e.mode).provides).filter(c => c.where == Output and c.name == output).map(c => c.cap))
      .flatten()

  pure def pipeTerms(g: Graph, k: Connection): Set[Capability] =
    if (k.pipe == Bounded) Set(FifoPerStream, Backpressure)
    else if (k.pipe == Broadcast) Set(FifoPerStream)
    else if (k.pipe == Qos)
      Set(FifoPerStream, Backpressure, ExplicitAcknowledgement, RetainedHistory)
        .union(if (resourceClaims(g, k.store).contains(Persistence)) Set(Persistence, Replay) else Set())
    else Set()

  // `connection_provides`: the pipe's terms; `persistence` and `replay` only
  // from a lossless pipe; `exactlyOnceDelivery` from a lossless pipe, a
  // durable output identity and a replay by the producer or the connection.
  pure def connectionProvides(g: Graph, k: Connection): Set[Capability] = {
    val terms = pipeTerms(g, k)
    val lossless = terms.contains(Backpressure)
    val kept = if (lossless) terms else terms.exclude(Set(Persistence, Replay))
    val out = outputProvides(g, k.producer, k.output)
    if (lossless and out.contains(OutputIdentityDurable) and (out.contains(Replay) or kept.contains(Replay)))
      kept.union(Set(ExactlyOnceDelivery))
    else kept
  }

  // `match_input`, for one required capability.
  pure def inputMet(cap: Capability, out: Set[Capability], connection: Set[Capability]): bool =
    if (cap == RestartableOutput) out.contains(cap) or connection.contains(Persistence)
    else if (cap == ExactlyOnceDelivery) out.contains(OutputIdentityDurable) and connection.contains(cap)
    else if (OF_THE_OUTPUT.contains(cap)) out.contains(cap)
    else connection.contains(cap)

  pure def requiredAt(e: ComponentEntry, where: str, name: str): Set[Capability] =
    declared(e.kind, e.mode).requires.filter(c => c.where == where and c.name == name).map(c => c.cap)

  pure def unmetInput(g: Graph, e: ComponentEntry, k: Connection): Set[Capability] =
    requiredAt(e, Input, k.input)
      .filter(cap => not(inputMet(cap, outputProvides(g, k.producer, k.output), connectionProvides(g, k))))

  // `check_dependency`: each capability required of a slot is provided by
  // the resource bound to it.
  pure def unmetSlot(g: Graph, e: ComponentEntry, b: Binding): Set[Capability] =
    requiredAt(e, Slot, b.slot).filter(cap => not(resourceClaims(g, b.resource).contains(cap)))

  // `environment`: what the host and the resources of the graph provide to
  // every component.
  pure def environment(g: Graph): Set[Capability] = {
    val provided = HOST.union(g.resources.map(r => resourceProvides(r.kind)).flatten().intersect(FROM_A_RESOURCE))
    if (provided.contains(ConfigurationPersistence)) provided.union(Set(StableComponentIds)) else provided
  }

  // `match_scope`.
  pure def unmetScope(g: Graph, e: ComponentEntry): Set[Capability] =
    requiredAt(e, Component, "").intersect(SCOPE).exclude(environment(g))

  // ------------------------------------------------------------------
  // The shape of the graph
  // ------------------------------------------------------------------

  pure def portKinds(e: ComponentEntry, direction: str, name: str): Set[str] =
    kindOf(e.kind).ports.filter(p => p.direction == direction and p.name == name).map(p => p.kind)

  // The subscriber's own end of a connection is wrong: it names an input
  // port that the kind does not have, a pipe that does not suit the port's
  // kind, a `qos` pipe without a store, or a limit on a pipe that does not
  // make its producer wait. The entry alone decides this.
  pure def ownEndWrong(e: ComponentEntry, k: Connection): bool = or {
    portKinds(e, Input, k.input) == Set(),
    (k.pipe == Lane) != (portKinds(e, Input, k.input) == Set(Bootstrap)),
    (k.pipe == Qos) != (k.store != ""),
    k.limit and not(Set(Bounded, Qos).contains(k.pipe)),
  }

  // The producer has the output port that the connection names, of the kind
  // of the subscriber's input port. It can be judged only while the producer
  // is present.
  pure def outputThere(g: Graph, e: ComponentEntry, k: Connection): bool =
    named(g, k.producer).forall(p => portKinds(p, Output, k.output) == portKinds(e, Input, k.input))

  // Both ends of the connection are present, and so is its pipe's store.
  pure def resolved(g: Graph, k: Connection): bool =
    present(g, k.producer) and (k.pipe != Qos or resourcePresent(g, k.store))

  pure def edges(g: Graph): Set[(str, str)] =
    g.components.map(e => e.inputs.map(k => (k.producer, e.name))).flatten()

  // Every pair joined by a path of connections. The connections of absent
  // producers count, so that an addition cannot close a cycle unseen.
  pure def reach(g: Graph): Set[(str, str)] =
    0.to(3).fold(edges(g), (found, i) =>
      found.union(tuples(found, edges(g)).filter(p => p._1._2 == p._2._1).map(p => (p._1._1, p._2._2))))

  // The pipe makes its producer wait when it is full, so it drops nothing
  // that it accepted. The entry alone decides this.
  pure def makesProducerWait(k: Connection): bool = Set(Bounded, Qos).contains(k.pipe)

  // T1 and T5: an input that must deliver each change once does not read
  // through a pipe that can drop a change. No producer and no replay can
  // give back what such a pipe dropped. The entry alone decides this.
  pure def ownPipeKeepsEachChange(e: ComponentEntry, k: Connection): bool =
    (k.pipe != Lane and requiredAt(e, Input, k.input).contains(ExactlyOnceDelivery)) implies makesProducerWait(k)

  // T6: a data connection states one of the five ways, and a bootstrap
  // connection states none. Only a `qos` pipe keeps the changes. An input
  // that must deliver each change once states a way that gives it every
  // change: a replay or a pipe that persists the changes, and a replay when
  // its pipe has a limit. The entry alone decides this.
  pure def catchUpStated(e: ComponentEntry, k: Connection): bool =
    if (k.pipe == Lane) k.catchUp == ""
    else and {
      CATCH_UPS.contains(k.catchUp),
      Set(KeptInMemory, PersistedByPipe).contains(k.catchUp) implies k.pipe == Qos,
      requiredAt(e, Input, k.input).contains(ExactlyOnceDelivery) implies and {
        FULL_CATCH_UPS.contains(k.catchUp),
        k.limit implies k.catchUp == ByReplay,
      },
    }

  // T6: the way that a data connection states is one that the kind lists
  // for its inputs. The entry and its kind decide this.
  pure def catchUpOffered(e: ComponentEntry, k: Connection): bool =
    (k.pipe != Lane and CATCH_UPS.contains(k.catchUp)) implies kindOf(e.kind).catchUps.contains(k.catchUp)

  // T6: the producer and the pipe give the way that the connection states.
  // A starting state comes from the producer's output or through a bootstrap
  // connection of the subscriber.
  pure def catchUpThere(g: Graph, e: ComponentEntry, k: Connection): bool =
    if (k.catchUp == ByReplay)
      outputProvides(g, k.producer, k.output).contains(Replay) or connectionProvides(g, k).contains(Replay)
    else if (k.catchUp == ByStartingState)
      outputProvides(g, k.producer, k.output).contains(StartingState) or e.inputs.exists(j => j.pipe == Lane)
    else if (k.catchUp == KeptInMemory) pipeTerms(g, k).contains(RetainedHistory)
    else if (k.catchUp == PersistedByPipe)
      pipeTerms(g, k).contains(RetainedHistory) and pipeTerms(g, k).contains(Persistence)
    else k.catchUp == ChangesOnly

  // The data connections on the paths into a component, its own left out.
  pure def upstream(g: Graph, name: str): Set[(ComponentEntry, Connection)] =
    g.components.map(x => x.inputs.filter(j => j.pipe != Lane).map(j => (x, j))).flatten()
      .filter(xj => xj._1.name != name and reach(g).contains((xj._1.name, name)))

  // T5: the connections on the paths into a component whose input must
  // deliver each change once, that have a pipe which can drop a change, or
  // a pipe with a limit and no replay.
  pure def weakLinks(g: Graph, e: ComponentEntry): Set[(ComponentEntry, Connection)] =
    if (e.inputs.exists(k => requiredAt(e, Input, k.input).contains(ExactlyOnceDelivery)))
      upstream(g, e.name).filter(xj =>
        not(pipeTerms(g, xj._2).contains(Backpressure)) or (xj._2.limit and xj._2.catchUp != ByReplay))
    else Set()

  // T5: the connections on those paths that do not catch up in full after a
  // stop.
  pure def skippingLinks(g: Graph, e: ComponentEntry): Set[(ComponentEntry, Connection)] =
    if (e.inputs.exists(k => requiredAt(e, Input, k.input).contains(ExactlyOnceDelivery)))
      upstream(g, e.name).filter(xj => not(FULL_CATCH_UPS.contains(xj._2.catchUp)))
    else Set()

  // ------------------------------------------------------------------
  // The check: the faults of an entry (T1)
  // ------------------------------------------------------------------

  // The scope capabilities that the host provides, with the laws applied.
  pure val HOST_SCOPE: Set[Capability] =
    if (HOST.contains(ConfigurationPersistence)) HOST.union(Set(StableComponentIds)) else HOST

  // The faults that the entry alone decides, with the catalogue and the
  // host. No other part of the graph can cure one of them.
  pure def entryFaults(e: ComponentEntry): Set[str] = {
    val d = declared(e.kind, e.mode)
    Set(
      if (not(d.known)) "kind" else "",
      if (e.slots.exists(b => not(kindOf(e.kind).slots.contains(b.slot)))
        or d.requires.exists(c => c.where == Slot and not(e.slots.exists(b => b.slot == c.name)))) "slot" else "",
      if (e.inputs.exists(k => ownEndWrong(e, k))) "ports" else "",
      if (requiredAt(e, Component, "").intersect(SCOPE).exclude(FROM_A_RESOURCE).exclude(HOST_SCOPE) != Set()) "scope" else "",
      if (e.inputs.exists(k => not(catchUpStated(e, k)))) "catch-up" else "",
      if (e.inputs.exists(k => not(catchUpOffered(e, k)))) "catch-up of the kind" else "",
      if (e.inputs.exists(k => not(ownPipeKeepsEachChange(e, k)))) "pipe can drop a change" else "",
    ).exclude(Set(""))
  }

  // The faults of a graph: the faults of each entry, and a cycle at each
  // component on it.
  pure def refusals(g: Graph): Set[Refusal] =
    g.components.map(e =>
      entryFaults(e).map(rule => { rule: rule, at: e.name })
        .union(if (reach(g).contains((e.name, e.name))) Set({ rule: "cycle", at: e.name }) else Set())).flatten()

  // ------------------------------------------------------------------
  // The findings: why a component waits (T2, D1, D2)
  // ------------------------------------------------------------------

  // A part that the component names is absent.
  pure val AbsentProducer = "absent producer"
  pure val AbsentPipeStore = "absent pipe store"
  pure val AbsentResource = "absent resource"
  // No resource of the graph provides a scope capability that a resource
  // can provide (`secrets`, `identity`).
  pure val ScopeNotProvided = "scope not provided"
  // The plugin of the component's kind is not installed. `part` is the kind.
  pure val PluginMissing = "plugin not installed"
  // A part is present and does not fit.
  pure val NoSuchOutput = "no such output"
  pure val InputNotMet = "input requirement not met"
  pure val CatchUpNotGiven = "catch-up not given"
  pure val PipeStoreLacks = "pipe store lacks"
  pure val SlotNotMet = "slot requirement not met"
  pure val PathDrops = "path can drop a change"
  pure val PathSkips = "path can skip a change"

  pure val PROBLEMS = Set(AbsentProducer, AbsentPipeStore, AbsentResource, ScopeNotProvided, PluginMissing,
    NoSuchOutput, InputNotMet, CatchUpNotGiven, PipeStoreLacks, SlotNotMet, PathDrops, PathSkips)
  // The problems whose `part` is a resource. The `part` of the others is a
  // component.
  pure val ABOUT_A_RESOURCE = Set(AbsentPipeStore, AbsentResource, PipeStoreLacks, SlotNotMet)
  // The problems that keep a component from being built. The others keep it
  // from starting.
  pure val HOLDS_BUILD = Set(AbsentResource, SlotNotMet, ScopeNotProvided, PluginMissing)

  pure val NO_FINDINGS: Set[Finding] = Set()

  pure def finding(at: str, problem: str, part: str, via: str, needs: str): Finding =
    { at: at, problem: problem, part: part, via: via, needs: needs,
      holds: if (HOLDS_BUILD.contains(problem)) "build" else "start" }

  // The findings of one input. A requirement is matched only while both
  // ends and the pipe's store are present and the producer has the port.
  pure def inputFindings(g: Graph, e: ComponentEntry, k: Connection): Set[Finding] = {
    val store = if (k.pipe == Qos) k.store else ""
    val judged = resolved(g, k) and outputThere(g, e, k)
    val absentProducer =
      if (not(present(g, k.producer))) Set(finding(e.name, AbsentProducer, k.producer, "", "")) else NO_FINDINGS
    val absentStore =
      if (k.pipe == Qos and not(resourcePresent(g, k.store))) Set(finding(e.name, AbsentPipeStore, k.store, "", ""))
      else NO_FINDINGS
    val storeLacks =
      if (k.pipe == Qos and resourcePresent(g, k.store) and not(resourceClaims(g, k.store).contains(IndexedState)))
        Set(finding(e.name, PipeStoreLacks, k.store, "", IndexedState))
      else NO_FINDINGS
    val noOutput =
      if (present(g, k.producer) and not(outputThere(g, e, k))) Set(finding(e.name, NoSuchOutput, k.producer, "", k.output))
      else NO_FINDINGS
    val unmet =
      if (judged) unmetInput(g, e, k).map(cap => finding(e.name, InputNotMet, k.producer, store, cap)) else NO_FINDINGS
    val catchUp =
      if (judged and k.pipe != Lane and not(catchUpThere(g, e, k)))
        Set(finding(e.name, CatchUpNotGiven, k.producer, store, k.catchUp))
      else NO_FINDINGS
    absentProducer.union(absentStore).union(storeLacks).union(noOutput).union(unmet).union(catchUp)
  }

  pure def slotFindings(g: Graph, e: ComponentEntry, b: Binding): Set[Finding] =
    if (not(resourcePresent(g, b.resource))) Set(finding(e.name, AbsentResource, b.resource, "", ""))
    else unmetSlot(g, e, b).map(cap => finding(e.name, SlotNotMet, b.resource, "", cap))

  // Every finding at one component.
  pure def findingsAt(g: Graph, e: ComponentEntry): Set[Finding] =
    e.inputs.map(k => inputFindings(g, e, k)).flatten()
      .union(e.slots.map(b => slotFindings(g, e, b)).flatten())
      .union(unmetScope(g, e).intersect(FROM_A_RESOURCE).map(cap => finding(e.name, ScopeNotProvided, "", "", cap)))
      .union(weakLinks(g, e).map(xj => finding(e.name, PathDrops, xj._1.name, "", ExactlyOnceDelivery)))
      .union(skippingLinks(g, e).map(xj => finding(e.name, PathSkips, xj._1.name, "", FullCatchUp)))
      .union(if (g.missing.contains(e.kind)) Set(finding(e.name, PluginMissing, e.kind, "", "")) else NO_FINDINGS)

  // V2: what needs fixing in a graph.
  pure def findings(g: Graph): Set[Finding] = g.components.map(e => findingsAt(g, e)).flatten()

  // A component that waits for nothing.
  pure def satisfied(g: Graph, e: ComponentEntry): bool = findingsAt(g, e) == Set()

  // ------------------------------------------------------------------
  // What a component needs, stated the other way round
  // ------------------------------------------------------------------

  // The connection can be bound: its producer is present and has the output
  // port, the store of its pipe is present and can hold the pipe, the
  // producer and the connection provide what the input requires, and the
  // way to catch up is there.
  pure def bindable(g: Graph, e: ComponentEntry, k: Connection): bool = and {
    present(g, k.producer),
    outputThere(g, e, k),
    k.pipe == Qos implies (resourcePresent(g, k.store) and resourceClaims(g, k.store).contains(IndexedState)),
    requiredAt(e, Input, k.input).forall(cap =>
      inputMet(cap, outputProvides(g, k.producer, k.output), connectionProvides(g, k))),
    k.pipe == Lane or catchUpThere(g, e, k),
  }

  // The component's object can be built: the plugin of its kind is
  // installed, every slot has a resource that provides what the slot
  // requires, and the scope provides what the component requires of it.
  pure def canBuild(g: Graph, e: ComponentEntry): bool = and {
    not(g.missing.contains(e.kind)),
    e.slots.forall(b => resourcePresent(g, b.resource)
      and requiredAt(e, Slot, b.slot).subseteq(resourceClaims(g, b.resource))),
    requiredAt(e, Component, "").intersect(SCOPE).subseteq(environment(g)),
  }

  // The component can start: every input can be bound, and no path into an
  // input that must deliver each change once can drop or skip a change.
  pure def canStart(g: Graph, e: ComponentEntry): bool =
    e.inputs.forall(k => bindable(g, e, k)) and weakLinks(g, e) == Set() and skippingLinks(g, e) == Set()

  // ------------------------------------------------------------------
  // Validation (V1)
  // ------------------------------------------------------------------

  // T1: the entries that the change adds or updates and whose kind has no
  // plugin installed. An entry that the change leaves as it is, is not
  // checked again.
  pure def pluginRefusals(g: Graph, proposed: Graph): Set[Refusal] =
    proposed.components.exclude(g.components).filter(e => proposed.missing.contains(e.kind))
      .map(e => { rule: "plugin", at: e.name })

  // The answer to the change of `g` into `proposed`, from the two graphs
  // alone. To validate a whole definition, `g` is the empty graph.
  pure def validate(g: Graph, proposed: Graph): Answer = {
    val refused = refusals(proposed).union(pluginRefusals(g, proposed))
    if (refused != Set()) { accepted: false, refused: refused, made: NO_FINDINGS, cleared: NO_FINDINGS }
    else { accepted: true, refused: refused,
           made: findings(proposed).exclude(findings(g)), cleared: findings(g).exclude(findings(proposed)) }
  }

  // ------------------------------------------------------------------
  // State and changes
  // ------------------------------------------------------------------

  var graph: Graph
  // The graph before the last change, and the last change.
  var before: Graph
  var last: Change
  var changes: int

  pure val EMPTY: Graph = { components: Set(), resources: Set(), missing: Set() }
  pure val NO_REFUSALS: Set[Refusal] = Set()

  action init = all {
    graph' = EMPTY,
    before' = EMPTY,
    last' = { op: "none", part: "", name: "", existed: false,
      answer: { accepted: true, refused: NO_REFUSALS, made: NO_FINDINGS, cleared: NO_FINDINGS } },
    changes' = 0,
  }

  // A change is applied when validation accepts it. Its answer is the
  // answer of validation.
  action change(op: str, part: str, name: str, existed: bool, proposed: Graph): bool = {
    val answer = validate(graph, proposed)
    all {
      changes < MAX_CHANGES,
      graph' = if (answer.accepted) proposed else graph,
      before' = graph,
      last' = { op: op, part: part, name: name, existed: existed, answer: answer },
      changes' = changes + 1,
    }
  }

  // A component is added, or updated when one of its name is present.
  action applyComponent = {
    nondet e = COMPONENT_MENU.oneOf()
    change("apply", "component", e.name, present(graph, e.name),
      { ...graph, components: graph.components.filter(x => x.name != e.name).union(Set(e)) })
  }

  action removeComponent = {
    nondet e = COMPONENT_MENU.oneOf()
    all {
      present(graph, e.name),
      change("remove", "component", e.name, true, { ...graph, components: graph.components.filter(x => x.name != e.name) }),
    }
  }

  action applyResource = {
    nondet r = RESOURCE_MENU.oneOf()
    change("apply", "resource", r.name, resourcePresent(graph, r.name),
      { ...graph, resources: graph.resources.filter(x => x.name != r.name).union(Set(r)) })
  }

  action removeResource = {
    nondet r = RESOURCE_MENU.oneOf()
    all {
      resourcePresent(graph, r.name),
      change("remove", "resource", r.name, true, { ...graph, resources: graph.resources.filter(x => x.name != r.name) }),
    }
  }

  // The plugin of a kind goes away, or returns. It is not a change of the
  // definition.
  action pluginGoes = {
    nondet kind = KINDS.oneOf()
    all {
      PLUGINS_THAT_GO.contains(kind),
      not(graph.missing.contains(kind)),
      change("remove", "plugin", kind, true, { ...graph, missing: graph.missing.union(Set(kind)) }),
    }
  }

  action pluginReturns = {
    nondet kind = KINDS.oneOf()
    all {
      graph.missing.contains(kind),
      change("apply", "plugin", kind, false, { ...graph, missing: graph.missing.exclude(Set(kind)) }),
    }
  }

  action step = any { applyComponent, removeComponent, applyResource, removeResource, pluginGoes, pluginReturns }

  // ------------------------------------------------------------------
  // Properties of the catalogue
  // ------------------------------------------------------------------

  // An instance's claims lie within its kind's lists, and the lists do not
  // overlap (capabilities.md, "A kind's four lists").
  val declarationsWithinKindLists = tuples(KINDS, MODES).forall(km => {
    val kind = kindOf(km._1)
    val d = declared(km._1, km._2)
    d.known implies and {
      kind.provides.subseteq(d.provides),
      d.provides.subseteq(kind.provides.union(kind.mayProvide)),
      kind.requires.subseteq(d.requires),
      d.requires.subseteq(kind.requires.union(kind.mayRequire)),
      kind.provides.intersect(kind.mayProvide) == Set(),
      kind.requires.intersect(kind.mayRequire) == Set(),
    }
  })

  // A claim is at a site that the kind has (`validate_role` and the sites of
  // capabilities.md).
  val claimsAtSitesOfTheKind = KINDS.forall(name => {
    val kind = kindOf(name)
    kind.provides.union(kind.mayProvide).union(kind.requires).union(kind.mayRequire).forall(c => or {
      c.where == Component,
      c.where == Slot and kind.slots.contains(c.name),
      kind.ports.exists(p => p.direction == c.where and p.name == c.name),
    })
  })

  // T6: a kind lists ways to catch up exactly when it has a data input, and
  // only ways that exist. A kind whose input must always deliver each
  // change once lists only the ways that give every change.
  val kindsListTheirCatchUps = KINDS.forall(name => {
    val kind = kindOf(name)
    and {
      kind.catchUps.subseteq(CATCH_UPS),
      (kind.catchUps != Set()) == kind.ports.exists(p => p.direction == Input and p.kind == Data),
      kind.requires.exists(c => c.where == Input and c.cap == ExactlyOnceDelivery)
        implies kind.catchUps.subseteq(Set(ByReplay, PersistedByPipe)),
    }
  })

  // `validate_role`: the ports of each role.
  val rolesHaveTheirPorts = KINDS.forall(name => {
    val kind = kindOf(name)
    val dataIn = kind.ports.filter(p => p.direction == Input and p.kind == Data).size()
    val dataOut = kind.ports.filter(p => p.direction == Output and p.kind == Data).size()
    val stateIn = kind.ports.filter(p => p.direction == Input and p.kind == Bootstrap).size()
    val stateOut = kind.ports.filter(p => p.direction == Output and p.kind == Bootstrap).size()
    and {
      stateIn <= 1,
      kind.role == Source implies (dataIn == 0 and dataOut > 0),
      kind.role == ContinuousModel implies (dataIn > 0 and dataOut > 0),
      kind.role == Reaction implies (dataIn > 0 and dataOut == 0 and stateOut == 0),
      kind.role == BootstrapProvider implies (dataIn == 0 and dataOut == 0 and stateIn == 0 and stateOut > 0),
    }
  })

  // ------------------------------------------------------------------
  // Properties of every graph that the check accepts
  // ------------------------------------------------------------------

  def connections: Set[(ComponentEntry, Connection)] =
    graph.components.map(e => e.inputs.map(k => (e, k))).flatten()
  // The connections that can be bound.
  def bound: Set[(ComponentEntry, Connection)] = connections.filter(ek => bindable(graph, ek._1, ek._2))

  val namesAreUnique = and {
    graph.components.forall(a => graph.components.forall(b => a.name == b.name implies a == b)),
    graph.resources.forall(a => graph.resources.forall(b => a.name == b.name implies a == b)),
  }

  // T1: no entry of the graph has a fault of its own, and the graph has no
  // cycle, also after a removal. So the graph, validated as a definition on
  // its own, is accepted while every plugin is installed.
  val acceptedEntriesHaveNoFault = refusals(graph) == Set()

  // T1: a change is refused only when the entry that it applies has a
  // fault. The answer also names the other components of a cycle that the
  // entry closes. A change of a resource is never refused.
  val refusedOnlyForItsOwnEntry = not(last.answer.accepted) implies and {
    last.part == "component",
    last.answer.refused.exists(r => r.at == last.name),
    last.answer.refused.forall(r => r.at == last.name or r.rule == "cycle"),
  }

  // What can connect to what: a connection that can be bound joins an
  // output port of the producer to an input port of the subscriber, of one
  // port kind.
  val connectionsJoinOutputToInput = bound.forall(ek =>
    named(graph, ek._2.producer).forall(p => and {
      portKinds(p, Output, ek._2.output) != Set(),
      portKinds(p, Output, ek._2.output) == portKinds(ek._1, Input, ek._2.input),
    }))

  // A source has no producer. A reaction has no subscriber that can be
  // bound.
  val rolesConnectTheRightWay = and {
    connections.forall(ek => kindOf(ek._1.kind).role != Source and kindOf(ek._1.kind).role != BootstrapProvider),
    bound.forall(ek => named(graph, ek._2.producer).forall(p => kindOf(p.kind).role != Reaction)),
  }

  val noCycle = graph.components.forall(e => not(reach(graph).contains((e.name, e.name))))

  // D1: no component waits without a finding, and no finding is at a
  // component that has what it needs. A component can be built exactly when
  // it has no finding that holds its build, and it can start exactly when
  // it has no finding that holds its start.
  val noSilentWait = graph.components.forall(e => and {
    canBuild(graph, e) == not(findingsAt(graph, e).exists(f => f.holds == "build")),
    canStart(graph, e) == not(findingsAt(graph, e).exists(f => f.holds == "start")),
  })

  // D2: a finding says what is wrong. An absent part is named and is
  // absent. A part that does not fit is named and is present, and the
  // finding says what it must provide.
  val findingSaysWhatIsWrong = findings(graph).forall(f => and {
    present(graph, f.at),
    PROBLEMS.contains(f.problem),
    (f.holds == "build") == HOLDS_BUILD.contains(f.problem),
    (f.holds == "start") == not(HOLDS_BUILD.contains(f.problem)),
    f.problem == AbsentProducer implies (f.part != "" and not(present(graph, f.part)) and f.needs == ""),
    Set(AbsentPipeStore, AbsentResource).contains(f.problem)
      implies (f.part != "" and not(resourcePresent(graph, f.part)) and f.needs == ""),
    Set(NoSuchOutput, InputNotMet, CatchUpNotGiven, PathDrops, PathSkips).contains(f.problem)
      implies (present(graph, f.part) and f.part != f.at and f.needs != ""),
    Set(PipeStoreLacks, SlotNotMet).contains(f.problem) implies (resourcePresent(graph, f.part) and f.needs != ""),
    f.problem == ScopeNotProvided implies (f.part == "" and FROM_A_RESOURCE.contains(f.needs)),
    f.problem == PluginMissing implies (graph.missing.contains(f.part) and f.needs == ""
      and graph.components.exists(e => e.name == f.at and e.kind == f.part)),
  })

  // D3: a finding names every part that decides it. A change that touches
  // no part of a finding neither makes it nor clears it.
  def touches(f: Finding, c: Change): bool = or {
    c.part == "component" and c.name == f.at,
    c.part == "component" and not(ABOUT_A_RESOURCE.contains(f.problem)) and f.problem != PluginMissing and c.name == f.part,
    c.part == "plugin" and f.problem == PluginMissing and c.name == f.part,
    c.part == "resource" and ABOUT_A_RESOURCE.contains(f.problem) and c.name == f.part,
    c.part == "resource" and f.via != "" and c.name == f.via,
    c.part == "resource" and f.problem == ScopeNotProvided,
    // A component on the path from the connection that can drop or skip a
    // change.
    Set(PathDrops, PathSkips).contains(f.problem) and c.part == "component" and and {
      reach(before).union(reach(graph)).contains((f.part, c.name)),
      reach(before).union(reach(graph)).contains((c.name, f.at)),
    },
  }
  val findingChangesOnlyWithItsParts = findings(before).union(findings(graph)).forall(f =>
    not(touches(f, last)) implies (findings(before).contains(f) == findings(graph).contains(f)))

  // V1: the answer of validation is what then happened. An accepted change
  // gives the proposed graph, and the graph's findings are the earlier ones
  // without those the answer cleared and with those it made. A refused
  // change changes nothing (T1).
  val answerMatchesTheGraph =
    if (last.answer.accepted) and {
      last.answer == validate(before, graph),
      findings(graph) == findings(before).exclude(last.answer.cleared).union(last.answer.made),
    } else and {
      graph == before,
      last.answer.made == Set(),
      last.answer.cleared == Set(),
    }
  val refusedChangeChangesNothing = not(last.answer.accepted) implies graph == before
  // T3: a removal is never refused.
  val removalNeverRefused = last.op == "remove" implies last.answer.accepted

  // T2: a plugin that goes away or returns is never refused, and it changes
  // no entry and no resource of the graph.
  val pluginChangeKeepsTheDefinition = last.part == "plugin" implies and {
    last.answer.accepted,
    graph.components == before.components,
    graph.resources == before.resources,
  }
  // T1: no entry enters the graph, and none is updated, while the plugin of
  // its kind is not installed.
  val noEntryAppliedWithoutItsPlugin =
    graph.components.exclude(before.components).forall(e => not(graph.missing.contains(e.kind)))
  // T2: a missing plugin holds the build of the components of its kind, and
  // of no other component.
  val missingPluginHoldsOnlyItsKind = graph.components.forall(e =>
    findingsAt(graph, e).exists(f => f.problem == PluginMissing) == graph.missing.contains(e.kind))

  // A component that waits for nothing has everything it requires.
  val satisfiedHasAllItRequires = graph.components.forall(e => satisfied(graph, e) implies and {
    e.inputs.forall(k => present(graph, k.producer) and unmetInput(graph, e, k) == Set()),
    declared(e.kind, e.mode).requires.forall(c => c.where == Slot implies
      e.slots.exists(b => b.slot == c.name and resourceClaims(graph, b.resource).contains(c.cap))),
    unmetScope(graph, e) == Set(),
  })

  // A connection that can be bound and is required to deliver each change
  // once has a lossless pipe, a producer with a durable output identity and
  // a replay.
  val exactlyOnceNeedsLosslessDurableReplay = bound.forall(ek =>
    requiredAt(ek._1, Input, ek._2.input).contains(ExactlyOnceDelivery) implies and {
      pipeTerms(graph, ek._2).contains(Backpressure),
      outputProvides(graph, ek._2.producer, ek._2.output).contains(OutputIdentityDurable),
      outputProvides(graph, ek._2.producer, ek._2.output).contains(Replay) or pipeTerms(graph, ek._2).contains(Replay),
    })

  // A subscriber that requires a restartable output is bound to an output
  // without one only through a lossless pipe on a store that provides
  // persistence.
  val volatileOutputNeedsDurablePipe = bound.forall(ek =>
    (requiredAt(ek._1, Input, ek._2.input).contains(RestartableOutput)
      and not(outputProvides(graph, ek._2.producer, ek._2.output).contains(RestartableOutput))) implies and {
      ek._2.pipe == Qos,
      resourceClaims(graph, ek._2.store).contains(Persistence),
    })

  // T5: a component that can start, and whose input must deliver each
  // change once, is never reached through a pipe that can drop a change.
  val exactlyOnceNeverAfterAPipeThatDrops = connections.forall(ek =>
    (canStart(graph, ek._1) and requiredAt(ek._1, Input, ek._2.input).contains(ExactlyOnceDelivery)) implies
      connections.forall(xj =>
        (xj._2.pipe != Lane and (xj._1.name == ek._1.name or reach(graph).contains((xj._1.name, ek._1.name))))
          implies xj._2.pipe != Broadcast))

  // T5: a component that can start, and whose input must deliver each
  // change once, is never reached through a pipe with a limit, unless that
  // connection catches up by a replay.
  val exactlyOnceNeverAfterACutOffWithoutReplay = connections.forall(ek =>
    (canStart(graph, ek._1) and requiredAt(ek._1, Input, ek._2.input).contains(ExactlyOnceDelivery)) implies
      connections.forall(xj =>
        (xj._2.pipe != Lane and (xj._1.name == ek._1.name or reach(graph).contains((xj._1.name, ek._1.name))))
          implies (xj._2.limit implies xj._2.catchUp == ByReplay)))

  // T5: a component that can start, and whose input must deliver each
  // change once, is never reached through a connection that does not catch
  // up in full after a stop.
  val exactlyOnceNeverAfterAConnectionThatSkips = connections.forall(ek =>
    (canStart(graph, ek._1) and requiredAt(ek._1, Input, ek._2.input).contains(ExactlyOnceDelivery)) implies
      connections.forall(xj =>
        (xj._2.pipe != Lane and (xj._1.name == ek._1.name or reach(graph).contains((xj._1.name, ek._1.name))))
          implies Set(ByReplay, PersistedByPipe).contains(xj._2.catchUp)))

  // T5: a finding for a path names the connection that can lose a step: the
  // connection of another component, on a path into the one that waits. For
  // a drop, its pipe can drop a change, or has a limit without a replay.
  // For a skip, it does not catch up in full.
  val pathFindingNamesTheConnection = findings(graph).forall(f => and {
    f.problem == PathDrops implies and {
      f.part != f.at,
      named(graph, f.part).exists(x => x.inputs.exists(j =>
        j.pipe == Broadcast or (j.limit and j.catchUp != ByReplay))),
      reach(graph).contains((f.part, f.at)),
    },
    f.problem == PathSkips implies and {
      f.part != f.at,
      named(graph, f.part).exists(x => x.inputs.exists(j =>
        j.pipe != Lane and not(Set(ByReplay, PersistedByPipe).contains(j.catchUp)))),
      reach(graph).contains((f.part, f.at)),
    },
  })

  // T6: every data connection that can be bound has the way to catch up
  // that it states.
  val statedCatchUpIsThere = bound.forall(ek => ek._2.pipe != Lane implies or {
    ek._2.catchUp == ChangesOnly,
    ek._2.catchUp == ByReplay and (outputProvides(graph, ek._2.producer, ek._2.output).contains(Replay)
      or (ek._2.pipe == Qos and resourceClaims(graph, ek._2.store).contains(Persistence))),
    ek._2.catchUp == KeptInMemory and ek._2.pipe == Qos,
    ek._2.catchUp == PersistedByPipe and ek._2.pipe == Qos and resourceClaims(graph, ek._2.store).contains(Persistence),
    ek._2.catchUp == ByStartingState and (outputProvides(graph, ek._2.producer, ek._2.output).contains(StartingState)
      or ek._1.inputs.exists(j => j.pipe == Lane)),
  })

  // T6: an input that must deliver each change once catches up by a replay
  // or from a pipe that persists the changes, and by a replay when its pipe
  // has a limit.
  val exactlyOnceCatchesUpInFull = connections.forall(ek =>
    requiredAt(ek._1, Input, ek._2.input).contains(ExactlyOnceDelivery) implies and {
      Set(ByReplay, PersistedByPipe).contains(ek._2.catchUp),
      ek._2.limit implies ek._2.catchUp == ByReplay,
    })

  // T1 and T5: no input of the graph that must deliver each change once
  // reads through a pipe that can drop a change, also while its producer is
  // absent.
  val exactlyOnceNeverThroughAPipeThatDrops = connections.forall(ek =>
    (ek._2.pipe != Lane and requiredAt(ek._1, Input, ek._2.input).contains(ExactlyOnceDelivery))
      implies Set(Bounded, Qos).contains(ek._2.pipe))

  // T6: the way to catch up of every data connection of the graph is one
  // that its kind lists.
  val statedCatchUpIsOfferedByTheKind = connections.forall(ek =>
    ek._2.pipe != Lane implies kindOf(ek._1.kind).catchUps.contains(ek._2.catchUp))

  // ------------------------------------------------------------------
  // Witnesses
  // ------------------------------------------------------------------

  def isSatisfied(g: Graph, name: str): bool = named(g, name).exists(e => satisfied(g, e))
  def refusedFor(rule: str): bool = not(last.answer.accepted) and last.answer.refused.exists(r => r.rule == rule)
  def waitsFor(problem: str): bool = findings(graph).exists(f => f.problem == problem)

  val witnessNoSatisfiedChain =
    not(graph.components.exists(e => kindOf(e.kind).role == Reaction and satisfied(graph, e)
      and e.inputs.exists(k => named(graph, k.producer).exists(p => kindOf(p.kind).role == ContinuousModel
        and satisfied(graph, p) and p.inputs.exists(j => isSatisfied(graph, j.producer))))))
  // T2: a component waits for a part that is absent.
  val witnessNoWaitForProducer = not(waitsFor(AbsentProducer))
  val witnessNoWaitForPipeStore = not(waitsFor(AbsentPipeStore))
  val witnessNoWaitForResource = not(waitsFor(AbsentResource))
  val witnessNoWaitForScope = not(waitsFor(ScopeNotProvided))
  // T2: a component waits for a part that is present and does not fit.
  val witnessNoWaitForOutput = not(waitsFor(NoSuchOutput))
  val witnessNoWaitForInputRequirement = not(waitsFor(InputNotMet))
  val witnessNoWaitForSlotRequirement = not(waitsFor(SlotNotMet))
  val witnessNoWaitForPath = not(waitsFor(PathDrops))
  val witnessNoWaitForPathThatSkips = not(waitsFor(PathSkips))
  // A component waits for a path because of a pipe with a limit.
  val witnessNoWaitForPathWithALimit =
    not(findings(graph).exists(f => f.problem == PathDrops
      and named(graph, f.part).exists(x => x.inputs.forall(j => j.pipe != Broadcast))))
  // A component whose input must deliver each change once waits for
  // nothing after a pipe with a limit, because that connection catches up
  // by a replay.
  val witnessNoStartAfterALimitWithReplay =
    not(graph.components.exists(e => satisfied(graph, e)
      and e.inputs.exists(k => requiredAt(e, Input, k.input).contains(ExactlyOnceDelivery))
      and upstream(graph, e.name).exists(xj => xj._2.limit)))
  // A connection states that its pipe persists the changes, and the store
  // of the pipe does not provide persistence: the subscriber waits.
  val witnessNoWaitForPersistingStore =
    not(findings(graph).exists(f => f.problem == CatchUpNotGiven and f.needs == PersistedByPipe and f.via != ""))
  val witnessNoWaitForCatchUp = not(waitsFor(CatchUpNotGiven))
  // T1: each fault of an entry is refused.
  val witnessNoRefusedKind = not(refusedFor("kind"))
  val witnessNoRefusedSlot = not(refusedFor("slot"))
  val witnessNoRefusedPorts = not(refusedFor("ports"))
  val witnessNoRefusedCycle = not(refusedFor("cycle"))
  val witnessNoRefusedScope = not(refusedFor("scope"))
  val witnessNoRefusedCatchUp = not(refusedFor("catch-up"))
  // A connection states a way to catch up that its kind does not list, and
  // the entry has no other fault.
  val witnessNoRefusedCatchUpOfTheKind =
    not(not(last.answer.accepted) and last.answer.refused.forall(r => r.rule == "catch-up of the kind"))
  // An input that must deliver each change once names a pipe that can drop
  // a change, and the entry has no other fault.
  val witnessNoRefusedPipeThatDrops =
    not(not(last.answer.accepted) and last.answer.refused.forall(r => r.rule == "pipe can drop a change"))
  // The same entry is refused while the graph has no component, so while
  // the producer that it names is absent.
  val witnessNoRefusedPipeThatDropsBeforeItsProducer =
    not(not(last.answer.accepted) and last.answer.refused.forall(r => r.rule == "pipe can drop a change")
      and graph.components == Set())
  // A subscriber that requires a restartable output is bound to a producer
  // without one, through a durable pipe.
  val witnessNoVolatileThroughDurablePipe =
    not(bound.exists(ek => requiredAt(ek._1, Input, ek._2.input).contains(RestartableOutput)
      and not(outputProvides(graph, ek._2.producer, ek._2.output).contains(RestartableOutput))))
  val witnessNoBootstrapConnection =
    not(connections.exists(ek => ek._2.pipe == Lane and present(graph, ek._2.producer) and satisfied(graph, ek._1)))
  // An accepted removal makes a component wait that waited for nothing.
  val witnessNoRemovalMakesWait =
    not(last.op == "remove" and graph.components.exists(e => isSatisfied(before, e.name) and not(satisfied(graph, e))))
  // The update of a producer or of a resource is accepted, and it makes a
  // component wait that waited for nothing. The answer says so.
  val witnessNoUpdateMakesAnotherWait =
    not(last.op == "apply" and last.existed and last.answer.accepted
      and last.answer.made.exists(f => f.at != last.name and isSatisfied(before, f.at)))
  // A component waits for a producer. A producer that does not fit it is
  // added and accepted. The component waits on, for a new reason.
  val witnessNoAdditionLeavesWaiting =
    not(last.op == "apply" and not(last.existed) and last.part == "component" and last.answer.accepted
      and last.answer.cleared.exists(f => f.problem == AbsentProducer and f.part == last.name
        and last.answer.made.exists(m => m.at == f.at and m.part == last.name)))
  // A connection names an output port that its producer does not have. It
  // is accepted while the producer is absent, and it is a finding when the
  // producer is added.
  val witnessNoShapeFoundLate =
    not(last.op == "apply" and not(last.existed) and last.answer.accepted
      and last.answer.made.exists(f => f.at != last.name and f.problem == NoSuchOutput))
  // A component changes its own pipe to one that can drop a change. The
  // change is accepted, and a component after it waits for the path.
  val witnessNoPipeChangeMakesAnotherWait =
    not(last.op == "apply" and last.existed and last.answer.accepted
      and last.answer.made.exists(f => f.problem == PathDrops and f.at != last.name))
  // D3: a finding at one component is cleared by a change of the part that
  // it names, and that component then waits for nothing.
  val witnessNoFindingClearedByItsPart =
    not(last.answer.cleared.exists(f => f.at != last.name and f.needs != "" and isSatisfied(graph, f.at)))
  // D3: a finding is cleared by a change of the component that it is at.
  val witnessNoFindingClearedAtItself =
    not(last.op == "apply" and last.existed
      and last.answer.cleared.exists(f => f.at == last.name and f.needs != "" and isSatisfied(graph, f.at)))
  // T2: a plugin goes away, and the component of its kind waits for it.
  val witnessNoWaitForPlugin = not(waitsFor(PluginMissing))
  // The plugin returns, and the component that waited for it waits for
  // nothing.
  val witnessNoPluginFindingCleared =
    not(last.op == "apply" and last.part == "plugin" and last.answer.cleared.exists(f =>
      f.problem == PluginMissing and graph.components.exists(e => e.name == f.at and satisfied(graph, e))))
  // A component of another kind waits for nothing while a plugin is missing.
  val witnessNoOtherComponentSatisfiedWhilePluginMissing =
    not(waitsFor(PluginMissing) and graph.components.exists(e => satisfied(graph, e)))
  // T1: an entry is refused because the plugin of its kind is not installed:
  // a new entry, and an update of an entry that the graph has.
  val witnessNoRefusedPlugin = not(refusedFor("plugin") and not(last.existed))
  val witnessNoRefusedUpdateWithoutPlugin = not(refusedFor("plugin") and last.existed)
  // An entry that the graph has is applied again as it is while its plugin
  // is missing, and the change is accepted.
  val witnessNoSameEntryAppliedWithoutPlugin =
    not(last.op == "apply" and last.part == "component" and last.answer.accepted
      and graph.components.exists(e => e.name == last.name and graph.missing.contains(e.kind)))
  // The graph as it is stored, validated as a new definition, is refused
  // while a plugin of one of its kinds is missing.
  val witnessNoStoredDefinitionRefusedAsNew =
    not(waitsFor(PluginMissing) and validate(EMPTY, graph).refused.exists(r => r.rule == "plugin"))
  // V1: a whole definition with a component that waits is accepted, and the
  // answer of its validation lists the finding.
  val witnessNoDefinitionValidatedWithFindings =
    not(graph.components.size() >= 2 and validate(EMPTY, graph).accepted and validate(EMPTY, graph).made != Set())
  // A component that waits for nothing catches up in each of the four ways.
  def catchesUp(way: str): bool =
    bound.exists(ek => satisfied(graph, ek._1) and ek._2.catchUp == way)
  val witnessNoCatchUpByReplay = not(catchesUp(ByReplay))
  val witnessNoCatchUpByStartingState = not(catchesUp(ByStartingState))
  val witnessNoCatchUpKeptInMemory = not(catchesUp(KeptInMemory))
  val witnessNoCatchUpPersistedByPipe = not(catchesUp(PersistedByPipe))
  val witnessNoCatchUpChangesOnly = not(catchesUp(ChangesOnly))
  // An input that must deliver each change once is satisfied through a pipe
  // that persists the changes.
  val witnessNoExactlyOnceFromAPersistingPipe = not(connections.exists(ek => and {
    satisfied(graph, ek._1),
    requiredAt(ek._1, Input, ek._2.input).contains(ExactlyOnceDelivery),
    ek._2.catchUp == PersistedByPipe,
  }))
}

// ----------------------------------------------------------------------
// Instances
// ----------------------------------------------------------------------

// A source, a query and a reaction in a chain, with one state store. The
// menu has a volatile and an admitted source, a volatile and a persistent
// query read through a bounded, a broadcast or a `qos` pipe, with and
// without a limit and with each way to catch up, a reaction that claims
// nothing and a delivery reaction, and a memory and a durable store. No
// entry of the menu has a fault of its own, so no change is refused.
// check: graph_topology_chain invariant declarationsWithinKindLists holds
// check: graph_topology_chain invariant claimsAtSitesOfTheKind holds
// check: graph_topology_chain invariant rolesHaveTheirPorts holds
// check: graph_topology_chain invariant namesAreUnique holds
// check: graph_topology_chain invariant acceptedEntriesHaveNoFault holds
// check: graph_topology_chain invariant refusedOnlyForItsOwnEntry holds
// check: graph_topology_chain invariant connectionsJoinOutputToInput holds
// check: graph_topology_chain invariant rolesConnectTheRightWay holds
// check: graph_topology_chain invariant noCycle holds
// check: graph_topology_chain invariant noSilentWait holds
// check: graph_topology_chain invariant findingSaysWhatIsWrong holds
// check: graph_topology_chain invariant findingChangesOnlyWithItsParts holds
// check: graph_topology_chain invariant answerMatchesTheGraph holds
// check: graph_topology_chain invariant satisfiedHasAllItRequires holds
// check: graph_topology_chain invariant exactlyOnceNeedsLosslessDurableReplay holds
// check: graph_topology_chain invariant volatileOutputNeedsDurablePipe holds
// check: graph_topology_chain invariant exactlyOnceNeverAfterAPipeThatDrops holds
// check: graph_topology_chain invariant pathFindingNamesTheConnection holds
// check: graph_topology_chain invariant statedCatchUpIsThere holds
// check: graph_topology_chain invariant exactlyOnceNeverThroughAPipeThatDrops holds
// check: graph_topology_chain invariant exactlyOnceNeverAfterACutOffWithoutReplay holds
// check: graph_topology_chain invariant exactlyOnceNeverAfterAConnectionThatSkips holds
// check: graph_topology_chain invariant statedCatchUpIsOfferedByTheKind holds
// check: graph_topology_chain invariant kindsListTheirCatchUps holds
// check: graph_topology_chain invariant exactlyOnceCatchesUpInFull holds
// check: graph_topology_chain invariant refusedChangeChangesNothing holds
// check: graph_topology_chain invariant removalNeverRefused holds
// check: graph_topology_chain invariant witnessNoSatisfiedChain violated -- witness
// check: graph_topology_chain invariant witnessNoWaitForProducer violated -- witness
// check: graph_topology_chain invariant witnessNoWaitForPipeStore violated -- witness
// check: graph_topology_chain invariant witnessNoWaitForResource violated -- witness
// check: graph_topology_chain invariant witnessNoWaitForInputRequirement violated -- witness: a delivery reaction waits while its query has no durable output identity
// check: graph_topology_chain invariant witnessNoWaitForSlotRequirement violated -- witness: a persistent query waits while its store does not provide `persistence`
// check: graph_topology_chain invariant witnessNoWaitForPath violated -- witness: a reaction that requires `exactlyOnceDelivery` waits after a query that reads its source through a pipe that can drop changes
// check: graph_topology_chain invariant witnessNoWaitForCatchUp violated -- witness: a connection that states a replay waits while neither its producer nor its pipe can replay
// check: graph_topology_chain invariant witnessNoVolatileThroughDurablePipe violated -- witness
// check: graph_topology_chain invariant witnessNoRemovalMakesWait violated -- witness: any part can be removed, and the components that named it wait
// check: graph_topology_chain invariant witnessNoUpdateMakesAnotherWait violated -- witness: the update of a producer or a store is accepted, and a subscriber or user that waited for nothing now waits; the answer to the update lists the finding
// check: graph_topology_chain invariant witnessNoAdditionLeavesWaiting violated -- witness: a component that waits for a producer does not decide what that producer may be; a producer that does not fit it is accepted, and the component waits for a new reason
// check: graph_topology_chain invariant witnessNoPipeChangeMakesAnotherWait violated -- witness: a query changes its pipe to one that can drop changes; the change is accepted and the reaction after it waits
// check: graph_topology_chain invariant witnessNoFindingClearedByItsPart violated -- witness: a change of the part that a finding names clears it
// check: graph_topology_chain invariant witnessNoFindingClearedAtItself violated -- witness: a change of the component that waits clears its finding
// check: graph_topology_chain invariant witnessNoDefinitionValidatedWithFindings violated -- witness: a whole definition is accepted with a component that waits, and its validation lists the finding
// check: graph_topology_chain invariant witnessNoCatchUpByReplay violated -- witness
// check: graph_topology_chain invariant witnessNoCatchUpByStartingState violated -- witness
// check: graph_topology_chain invariant witnessNoCatchUpKeptInMemory violated -- witness
// check: graph_topology_chain invariant witnessNoCatchUpPersistedByPipe violated -- witness
// check: graph_topology_chain invariant witnessNoCatchUpChangesOnly violated -- witness
// check: graph_topology_chain invariant witnessNoWaitForPathThatSkips violated -- witness: a delivery reaction waits while its query follows changes only from the source, and the finding names the query
// check: graph_topology_chain invariant witnessNoWaitForPathWithALimit violated -- witness: a delivery reaction waits while its query reads through a pipe with a limit and does not catch up by a replay
// check: graph_topology_chain invariant witnessNoStartAfterALimitWithReplay violated -- witness: a pipe with a limit is on the path, its connection catches up by a replay, and the delivery reaction waits for nothing
// check: graph_topology_chain invariant witnessNoWaitForPersistingStore violated -- witness: a connection states that its pipe persists the changes, and it waits while the store of the pipe keeps them in memory only
module graph_topology_chain {
  import graph_topology(
    COMPONENT_MENU = Set(
      { name: "src", kind: "source", mode: "volatile", inputs: Set(), slots: Set() },
      { name: "src", kind: "source", mode: "admitted", inputs: Set(), slots: Set({ slot: "admission", resource: "store" }) },
      { name: "q", kind: "query", mode: "volatile", inputs: Set({ producer: "src", output: "out", input: "in", pipe: "bounded", store: "", catchUp: "changesOnly", limit: false }), slots: Set({ slot: "processing", resource: "store" }) },
      { name: "q", kind: "query", mode: "volatile", inputs: Set({ producer: "src", output: "out", input: "in", pipe: "bounded", store: "", catchUp: "replay", limit: false }), slots: Set({ slot: "processing", resource: "store" }) },
      { name: "q", kind: "query", mode: "persistent", inputs: Set({ producer: "src", output: "out", input: "in", pipe: "bounded", store: "", catchUp: "replay", limit: false }), slots: Set({ slot: "processing", resource: "store" }) },
      { name: "q", kind: "query", mode: "persistent", inputs: Set({ producer: "src", output: "out", input: "in", pipe: "broadcast", store: "", catchUp: "replay", limit: false }), slots: Set({ slot: "processing", resource: "store" }) },
      { name: "q", kind: "query", mode: "persistent", inputs: Set({ producer: "src", output: "out", input: "in", pipe: "qos", store: "store", catchUp: "persistedByPipe", limit: false }), slots: Set({ slot: "processing", resource: "store" }) },
      { name: "q", kind: "query", mode: "persistent", inputs: Set({ producer: "src", output: "out", input: "in", pipe: "qos", store: "store", catchUp: "keptInMemory", limit: false }), slots: Set({ slot: "processing", resource: "store" }) },
      { name: "q", kind: "query", mode: "persistent", inputs: Set({ producer: "src", output: "out", input: "in", pipe: "qos", store: "store", catchUp: "persistedByPipe", limit: true }), slots: Set({ slot: "processing", resource: "store" }) },
      { name: "q", kind: "query", mode: "persistent", inputs: Set({ producer: "src", output: "out", input: "in", pipe: "bounded", store: "", catchUp: "replay", limit: true }), slots: Set({ slot: "processing", resource: "store" }) },
      { name: "r", kind: "reaction", mode: "plain", inputs: Set({ producer: "q", output: "out", input: "in", pipe: "broadcast", store: "", catchUp: "startingState", limit: false }), slots: Set() },
      { name: "r", kind: "deliveryReaction", mode: "delivery", inputs: Set({ producer: "q", output: "out", input: "in", pipe: "bounded", store: "", catchUp: "replay", limit: false }), slots: Set({ slot: "delivery", resource: "store" }) }
    ),
    RESOURCE_MENU = Set({ name: "store", kind: "memoryStore" }, { name: "store", kind: "durableStore" }),
    HOST = Set("stableComponentIds"),
    PLUGINS_THAT_GO = Set(),
    MAX_CHANGES = 5
  ).*
}

// A source and a stored-procedure reaction that requires `identity` of its
// scope, with a durable store and an identity provider. One entry of the
// reaction states a way to catch up that its kind does not list. One reads
// through a pipe that persists the changes. Three more are refused for an
// input that must deliver each change once: one through that pipe with a
// limit, one through a pipe that keeps the changes in memory only, and one
// through a pipe that can drop a change.
// check: graph_topology_scope invariant acceptedEntriesHaveNoFault holds
// check: graph_topology_scope invariant refusedOnlyForItsOwnEntry holds
// check: graph_topology_scope invariant noSilentWait holds
// check: graph_topology_scope invariant findingSaysWhatIsWrong holds
// check: graph_topology_scope invariant findingChangesOnlyWithItsParts holds
// check: graph_topology_scope invariant answerMatchesTheGraph holds
// check: graph_topology_scope invariant satisfiedHasAllItRequires holds
// check: graph_topology_scope invariant exactlyOnceNeedsLosslessDurableReplay holds
// check: graph_topology_scope invariant statedCatchUpIsThere holds
// check: graph_topology_scope invariant exactlyOnceNeverThroughAPipeThatDrops holds
// check: graph_topology_scope invariant exactlyOnceNeverAfterACutOffWithoutReplay holds
// check: graph_topology_scope invariant exactlyOnceNeverAfterAConnectionThatSkips holds
// check: graph_topology_scope invariant statedCatchUpIsOfferedByTheKind holds
// check: graph_topology_scope invariant kindsListTheirCatchUps holds
// check: graph_topology_scope invariant exactlyOnceCatchesUpInFull holds
// check: graph_topology_scope invariant refusedChangeChangesNothing holds
// check: graph_topology_scope invariant removalNeverRefused holds
// check: graph_topology_scope invariant witnessNoWaitForScope violated -- witness
// check: graph_topology_scope invariant witnessNoWaitForInputRequirement violated -- witness: a reaction that requires `exactlyOnceDelivery` waits after a source without admission
// check: graph_topology_scope invariant witnessNoWaitForCatchUp violated -- witness: a reaction that delivers each change at least once states a replay, and waits after a source that cannot replay
// check: graph_topology_scope invariant witnessNoFindingClearedByItsPart violated -- witness: an identity provider is added, and the reaction that waited for `identity` waits for nothing
// check: graph_topology_scope invariant witnessNoRemovalMakesWait violated -- witness: any part can be removed, and the components that named it wait
// check: graph_topology_scope invariant witnessNoRefusedCatchUpOfTheKind violated -- witness: a connection that states a way to catch up which its kind does not list is refused, and for nothing else
// check: graph_topology_scope invariant witnessNoRefusedCatchUp violated -- witness: an input that must deliver each change once is refused when its pipe has a limit and its connection does not catch up by a replay, and when its pipe keeps the changes in memory only
// check: graph_topology_scope invariant witnessNoRefusedPipeThatDrops violated -- witness: an input that must deliver each change once is refused when its pipe can drop a change, and for nothing else
// check: graph_topology_scope invariant witnessNoRefusedPipeThatDropsBeforeItsProducer violated -- witness: the same entry is refused while the producer that it names is absent
// check: graph_topology_scope invariant witnessNoExactlyOnceFromAPersistingPipe violated -- witness: an input that must deliver each change once is satisfied through a pipe that persists the changes
module graph_topology_scope {
  import graph_topology(
    COMPONENT_MENU = Set(
      { name: "src", kind: "source", mode: "volatile", inputs: Set(), slots: Set() },
      { name: "src", kind: "source", mode: "admitted", inputs: Set(), slots: Set({ slot: "admission", resource: "store" }) },
      { name: "r", kind: "procedureReaction", mode: "identity", inputs: Set({ producer: "src", output: "out", input: "in", pipe: "bounded", store: "", catchUp: "replay", limit: false }), slots: Set({ slot: "delivery", resource: "store" }) },
      { name: "r", kind: "procedureReaction", mode: "atLeastOnce", inputs: Set({ producer: "src", output: "out", input: "in", pipe: "bounded", store: "", catchUp: "replay", limit: false }), slots: Set({ slot: "delivery", resource: "store" }) },
      { name: "r", kind: "procedureReaction", mode: "atLeastOnce", inputs: Set({ producer: "src", output: "out", input: "in", pipe: "bounded", store: "", catchUp: "changesOnly", limit: false }), slots: Set({ slot: "delivery", resource: "store" }) },
      { name: "r", kind: "procedureReaction", mode: "identity", inputs: Set({ producer: "src", output: "out", input: "in", pipe: "qos", store: "store", catchUp: "persistedByPipe", limit: false }), slots: Set({ slot: "delivery", resource: "store" }) },
      { name: "r", kind: "procedureReaction", mode: "identity", inputs: Set({ producer: "src", output: "out", input: "in", pipe: "qos", store: "store", catchUp: "persistedByPipe", limit: true }), slots: Set({ slot: "delivery", resource: "store" }) },
      { name: "r", kind: "procedureReaction", mode: "identity", inputs: Set({ producer: "src", output: "out", input: "in", pipe: "qos", store: "store", catchUp: "keptInMemory", limit: false }), slots: Set({ slot: "delivery", resource: "store" }) },
      { name: "r", kind: "procedureReaction", mode: "identity", inputs: Set({ producer: "src", output: "out", input: "in", pipe: "broadcast", store: "", catchUp: "replay", limit: false }), slots: Set({ slot: "delivery", resource: "store" }) }
    ),
    RESOURCE_MENU = Set({ name: "store", kind: "durableStore" }, { name: "idp", kind: "identityProvider" }),
    HOST = Set("stableComponentIds"),
    PLUGINS_THAT_GO = Set(),
    MAX_CHANGES = 5
  ).*
}

// Entries with a fault of their own, which the check must refuse, on a host
// that provides nothing: a setting that does not exist, a slot the kind does
// not have, a source with an input, a cycle, a source that needs stable IDs,
// and a connection that does not state how its subscriber catches up. And
// entries that are accepted and wait: a bootstrap output joined to a data
// input, and a reaction named as a producer.
// check: graph_topology_shapes invariant declarationsWithinKindLists holds
// check: graph_topology_shapes invariant claimsAtSitesOfTheKind holds
// check: graph_topology_shapes invariant rolesHaveTheirPorts holds
// check: graph_topology_shapes invariant namesAreUnique holds
// check: graph_topology_shapes invariant acceptedEntriesHaveNoFault holds
// check: graph_topology_shapes invariant refusedOnlyForItsOwnEntry holds
// check: graph_topology_shapes invariant connectionsJoinOutputToInput holds
// check: graph_topology_shapes invariant rolesConnectTheRightWay holds
// check: graph_topology_shapes invariant noCycle holds
// check: graph_topology_shapes invariant noSilentWait holds
// check: graph_topology_shapes invariant findingSaysWhatIsWrong holds
// check: graph_topology_shapes invariant findingChangesOnlyWithItsParts holds
// check: graph_topology_shapes invariant answerMatchesTheGraph holds
// check: graph_topology_shapes invariant statedCatchUpIsThere holds
// check: graph_topology_shapes invariant exactlyOnceNeverThroughAPipeThatDrops holds
// check: graph_topology_shapes invariant exactlyOnceNeverAfterACutOffWithoutReplay holds
// check: graph_topology_shapes invariant exactlyOnceNeverAfterAConnectionThatSkips holds
// check: graph_topology_shapes invariant statedCatchUpIsOfferedByTheKind holds
// check: graph_topology_shapes invariant kindsListTheirCatchUps holds
// check: graph_topology_shapes invariant refusedChangeChangesNothing holds
// check: graph_topology_shapes invariant removalNeverRefused holds
// check: graph_topology_shapes invariant witnessNoBootstrapConnection violated -- witness
// check: graph_topology_shapes invariant witnessNoRefusedKind violated -- witness
// check: graph_topology_shapes invariant witnessNoRefusedSlot violated -- witness
// check: graph_topology_shapes invariant witnessNoRefusedPorts violated -- witness
// check: graph_topology_shapes invariant witnessNoRefusedCycle violated -- witness
// check: graph_topology_shapes invariant witnessNoRefusedScope violated -- witness
// check: graph_topology_shapes invariant witnessNoRefusedCatchUp violated -- witness: a connection that states no way to catch up is refused, also while its producer is absent
// check: graph_topology_shapes invariant witnessNoWaitForOutput violated -- witness: a query waits while the component that it names as its producer has no data output
// check: graph_topology_shapes invariant witnessNoShapeFoundLate violated -- witness: a connection that names an output port of the wrong kind is accepted while its producer is absent; when the producer is added, the addition is accepted and the subscriber waits
module graph_topology_shapes {
  import graph_topology(
    COMPONENT_MENU = Set(
      { name: "boot", kind: "bootstrapProvider", mode: "plain", inputs: Set(), slots: Set() },
      { name: "q", kind: "query", mode: "volatile", inputs: Set({ producer: "boot", output: "state", input: "seed", pipe: "lane", store: "", catchUp: "", limit: false }), slots: Set({ slot: "processing", resource: "store" }) },
      { name: "q", kind: "query", mode: "volatile", inputs: Set({ producer: "boot", output: "state", input: "in", pipe: "bounded", store: "", catchUp: "changesOnly", limit: false }), slots: Set({ slot: "processing", resource: "store" }) },
      { name: "q", kind: "query", mode: "volatile", inputs: Set({ producer: "q2", output: "out", input: "in", pipe: "bounded", store: "", catchUp: "changesOnly", limit: false }), slots: Set({ slot: "processing", resource: "store" }) },
      { name: "q", kind: "query", mode: "volatile", inputs: Set({ producer: "q2", output: "out", input: "in", pipe: "bounded", store: "", catchUp: "changesOnly", limit: false }), slots: Set({ slot: "delivery", resource: "store" }) },
      { name: "q2", kind: "query", mode: "volatile", inputs: Set({ producer: "q", output: "out", input: "in", pipe: "bounded", store: "", catchUp: "changesOnly", limit: false }), slots: Set({ slot: "processing", resource: "store" }) },
      { name: "q2", kind: "query", mode: "volatile", inputs: Set({ producer: "r", output: "out", input: "in", pipe: "bounded", store: "", catchUp: "changesOnly", limit: false }), slots: Set({ slot: "processing", resource: "store" }) },
      { name: "r", kind: "reaction", mode: "plain", inputs: Set({ producer: "q", output: "out", input: "in", pipe: "broadcast", store: "", catchUp: "changesOnly", limit: false }), slots: Set() },
      { name: "r", kind: "reaction", mode: "plain", inputs: Set({ producer: "q", output: "out", input: "in", pipe: "broadcast", store: "", catchUp: "", limit: false }), slots: Set() },
      { name: "src", kind: "source", mode: "persistent", inputs: Set(), slots: Set() },
      { name: "src", kind: "source", mode: "admitted", inputs: Set(), slots: Set({ slot: "admission", resource: "store" }) },
      { name: "src", kind: "source", mode: "volatile", inputs: Set({ producer: "q", output: "out", input: "in", pipe: "bounded", store: "", catchUp: "changesOnly", limit: false }), slots: Set() }
    ),
    RESOURCE_MENU = Set({ name: "store", kind: "memoryStore" }),
    HOST = Set(),
    PLUGINS_THAT_GO = Set(),
    MAX_CHANGES = 4
  ).*
}

// A source and a reaction whose plugin can go away and return. The reaction
// has two entries, so that an update of it can be tried while its plugin
// is missing.
// check: graph_topology_plugin invariant acceptedEntriesHaveNoFault holds
// check: graph_topology_plugin invariant refusedOnlyForItsOwnEntry holds
// check: graph_topology_plugin invariant noSilentWait holds
// check: graph_topology_plugin invariant findingSaysWhatIsWrong holds
// check: graph_topology_plugin invariant findingChangesOnlyWithItsParts holds
// check: graph_topology_plugin invariant answerMatchesTheGraph holds
// check: graph_topology_plugin invariant satisfiedHasAllItRequires holds
// check: graph_topology_plugin invariant statedCatchUpIsThere holds
// check: graph_topology_plugin invariant refusedChangeChangesNothing holds
// check: graph_topology_plugin invariant removalNeverRefused holds
// check: graph_topology_plugin invariant pluginChangeKeepsTheDefinition holds
// check: graph_topology_plugin invariant noEntryAppliedWithoutItsPlugin holds
// check: graph_topology_plugin invariant missingPluginHoldsOnlyItsKind holds
// check: graph_topology_plugin invariant witnessNoWaitForPlugin violated -- witness: a plugin goes away after its component was accepted, and the component waits with a finding that names the kind
// check: graph_topology_plugin invariant witnessNoPluginFindingCleared violated -- witness: the plugin returns, and the component that waited for it waits for nothing
// check: graph_topology_plugin invariant witnessNoOtherComponentSatisfiedWhilePluginMissing violated -- witness: a component of another kind waits for nothing while the plugin is missing
// check: graph_topology_plugin invariant witnessNoRefusedPlugin violated -- witness: a new entry is refused while the plugin of its kind is not installed
// check: graph_topology_plugin invariant witnessNoRefusedUpdateWithoutPlugin violated -- witness: an update of an entry that the graph has is refused while its plugin is missing
// check: graph_topology_plugin invariant witnessNoSameEntryAppliedWithoutPlugin violated -- witness: an entry that the graph has is applied again as it is while its plugin is missing, and the change is accepted
// check: graph_topology_plugin invariant witnessNoStoredDefinitionRefusedAsNew violated -- witness: the stored graph, validated as a new definition, is refused while a plugin is missing
module graph_topology_plugin {
  import graph_topology(
    COMPONENT_MENU = Set(
      { name: "src", kind: "source", mode: "volatile", inputs: Set(), slots: Set() },
      { name: "r", kind: "reaction", mode: "plain", inputs: Set({ producer: "src", output: "out", input: "in", pipe: "bounded", store: "", catchUp: "changesOnly", limit: false }), slots: Set() },
      { name: "r", kind: "reaction", mode: "plain", inputs: Set({ producer: "src", output: "out", input: "in", pipe: "broadcast", store: "", catchUp: "changesOnly", limit: false }), slots: Set() }
    ),
    RESOURCE_MENU = Set({ name: "store", kind: "memoryStore" }),
    HOST = Set(),
    PLUGINS_THAT_GO = Set("reaction"),
    MAX_CHANGES = 5
  ).*
}
