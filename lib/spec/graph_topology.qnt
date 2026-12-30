// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// Graph topology: what a graph is made of, what can connect to what, how
// what one part requires is matched against what another part provides,
// what a change of the graph may do, and what the graph reports about a
// definition and about itself.
//
// The matching rules are DrasiLib's own, read from its code, for the parts
// that the design has. What a change may do and what the graph reports are
// a design. The design follows three decisions: any component can be
// removed, a component waits for a part that is absent or that does not
// fit, and the graph can always say what is wrong (`component_state.qnt`).
// DrasiLib differs from it today (see "Where DrasiLib differs today").
//
// This model has no data on its connections. `mcg.qnt` and `lcg.qnt` state
// how data flows between the components of a graph. In their words the
// producer of a connection is a sender, and its subscriber is a reader.
//
// What it describes:
// - K1. The parts: components with a role (`ComponentRole`), ports with a
//   direction and a kind (`PortDirection`, `PortKind`), connections,
//   resources with a role (`ResourceRole`: state store, secret store,
//   identity provider), and slots that bind a component to a resource.
// - K2. A connection joins an input port of one component, the subscriber, to
//   an output port of another, the producer. It has no parts of its own. An
//   input is matched to an output by the name and the kind of the port only.
//   A component names its bootstrap provider in the same way, through a port
//   of the kind `bootstrap`.
// - K3. Which ports a role has (`validate_role`,
//   lib/src/graph/engine/validation.rs).
// - K4. Claims: a capability at a site (`Claim`, `Site`,
//   components/contracts/src/component/capability.rs). The sites are the
//   component itself and its slots. A kind publishes four lists
//   (`KindCapabilities`: provides, mayProvide, requires, mayRequire) and an
//   instance declares claims within them (`InstanceDeclaration`).
// - The law: `configurationPersistence` also provides `stableComponentIds`
//   (`provided_closure`).
// - K5. The two places a requirement is matched: a slot against the resource
//   bound to it (`check_dependency`), and the component against its scope
//   (`match_scope`, `environment`), all in
//   components/contracts/src/component.
// - K6. The connections have no cycle (`dependency_order`, validation.rs).
// - Changes: a component or a resource is added, updated or removed. The
//   graph's check accepts or refuses each change as a whole.
// - The answer to a change, to a definition that is only validated, and to
//   the question of what needs fixing in the graph.
//
// The design for a changing graph:
// - T1. The check refuses a change only for a fault of the entry that the
//   change applies, and only for a fault that this entry decides: a kind or
//   setting that does not exist, a slot that the kind does not have, a
//   required slot that is not bound, a connection into an input port that
//   the kind does not have, a scope requirement that only the host can
//   meet, or a connection that closes a cycle. A change is also refused
//   when an entry that it adds or updates names a kind whose plugin is not
//   installed. A refused change changes nothing. No change is refused for
//   what another component requires.
// - T2. A part that is absent, or that is present and does not fit, is
//   never a fault. The component that has the requirement waits, and a
//   finding says why. A component that waits for a resource or for its
//   scope cannot be built (Pending in `component_state`). A component that
//   waits for a producer, or whose connection does not fit its producer,
//   cannot start (Blocked). A connection does not fit when its producer
//   does not have the output port that the connection names, of the kind of
//   the input port. The producer of a component that waits is not held back.
//   A plugin that goes away after its entries were accepted, or that is
//   missing when the process starts again, is such an absent part. Its
//   components cannot be built, a finding names the kind, and the other
//   components are not held back. Nothing is refused: no entry changed. The
//   definition as it is stored would be refused if it were applied as a new
//   one.
// - T3. A removal is never refused.
// - T4. A requirement is matched again whenever a part that decides it
//   changes, with the same rules.
//
// The design for what the graph reports:
// - D1. Every reason why a component cannot be built or cannot start is a
//   finding. A component without a finding has everything that the parts of
//   the graph must give it.
// - D2. A finding names the component that waits, what is wrong, the other
//   part, and what that part must provide and does not. It says whether the
//   component cannot be built or cannot start.
// - D3. A finding names every part that decides it. It comes and goes only
//   with a change of the component it is at or of a part it names.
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
// - An absent producer of an input, an absent bootstrap provider, an absent
//   state store, an absent secret store and an absent identity provider
//   make the component wait, as T2 says, and so does a scope without
//   `secrets` or `identity`, also for a member of an isolation group
//   (`ComponentRecord::awaiting`, components/contracts; `resolve_waits` and
//   `scope_waits`, lib/src/definition/compile.rs; `scope_resources`,
//   lib/src/definition/compatibility.rs). The list of what needs fixing has
//   one cause for each part that is absent. For a kind that requires
//   `identity` of its scope and an entry that names an absent identity
//   provider, that is the absent provider alone; `findingsAt` gives two
//   findings there, the absent resource and the scope's `identity`.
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
// - DrasiLib matches claims on a connection, and the design has none. A
//   kind claims capabilities at its output ports and requires capabilities
//   at its input ports (`Site::Output`, `Site::Input`;
//   `Capability::RestartableOutput`, `OutputIdentity`, `Replay`,
//   `StartingState`, `ExactlyOnceDelivery`;
//   components/contracts/src/component/capability.rs). A connection has a
//   pipe (`PipeEntry`, `PipeKind`: `bounded`, `broadcast`, `retained`,
//   `qos`; components/contracts/src/definition/entries.rs), which provides
//   more: its transport terms, `persistence`, `replay` and
//   `exactlyOnceDelivery` (`connection_provides`, capability.rs).
//   `match_input` (components/contracts/src/component/compatibility.rs)
//   matches what an input requires against the output of its producer and
//   against the connection. A `retained` or `qos` pipe names a state store,
//   and a component waits while that store is absent (`Awaiting::inputs`,
//   components/contracts). In the design an input is matched to an output
//   by the name and the kind of the port only.
// - For a component that declares `recovery`, the producers on the paths
//   into it are checked (`recovery`, lib/src/definition/compatibility.rs).
//   A subscriber that commits its progress and can catch up in no way is
//   refused when its connection is bound
//   (`Incompatibility::CatchUpUnavailable`,
//   lib/src/graph/engine/port_progress.rs). The design has neither check.
//   `mcg.qnt` and `lcg.qnt` state how a subscriber starts, and how it goes
//   on after it or its producer stopped.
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
// - The capability set is the part of DrasiLib's 23 entries that is asked
//   of a slot or of a scope (`Capability::dimension`), without
//   `temporaryStorage`, `childInstanceIsolation` and `reconstructible`.
// - What a port carries: the schema and the transforms of a port (rules C3
//   and C4 of `mcg.qnt`).
// - A component's declaration is fixed by its kind and one setting (its
//   mode). In DrasiLib `declare` also sees the claims of the bound
//   resources.
// - The catalogue stands for DrasiLib's standard kinds (capabilities.md,
//   "Standard kinds"): `source` for a network source with or without
//   `admission`, `query` for a stateful continuous model, `reaction` for a
//   reaction that claims nothing, `deliveryReaction` for a delivery
//   reaction, `procedureReaction` for a stored-procedure reaction,
//   `bootstrapProvider` for a bootstrap provider. Each kind has at most one
//   port of each sort. The journal store of an admitted source is folded
//   into its `admission` slot.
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
// - Bootstrap pairing (R2), admission journals (R5), a plugin's own rules
//   (R7), fingerprints, isolation groups and IDs.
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
  // "component" or "slot"; `name` names the slot.
  type Claim = { cap: Capability, where: str, name: str }
  type Port = { name: str, direction: str, kind: str }
  type Kind = {
    role: str,
    ports: Set[Port],
    slots: Set[str],
    provides: Set[Claim],
    mayProvide: Set[Claim],
    requires: Set[Claim],
    mayRequire: Set[Claim],
  }
  type Declaration = { known: bool, provides: Set[Claim], requires: Set[Claim] }
  // An input of a subscriber: the producer, the output port of the producer
  // and the input port of the subscriber. The kind of the input port says
  // what the connection is for: `data`, or `bootstrap` for the bootstrap
  // provider that the component names.
  type Connection = { producer: str, output: str, input: str }
  type Binding = { slot: str, resource: str }
  type ComponentEntry = { name: str, kind: str, mode: str, inputs: Set[Connection], slots: Set[Binding] }
  type ResourceEntry = { name: str, kind: str }
  // `missing` is the set of kinds whose plugin is not installed now.
  type Graph = { components: Set[ComponentEntry], resources: Set[ResourceEntry], missing: Set[str] }
  // A fault of an entry, and the component whose entry has it.
  type Refusal = { rule: str, at: str }
  // Why a component of the graph waits (D2). `at` is the component that
  // waits. `problem` says what is wrong. `part` is the other part that the
  // problem names: a producer, a resource, or the kind whose plugin is not
  // installed; for a scope capability it is empty. `needs` is what the part
  // must provide and does not: a capability or an output port. It is empty
  // when the part is absent. `holds` says what the component cannot do:
  // "build" or "start".
  type Finding = { at: str, problem: str, part: str, needs: str, holds: str }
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

  pure val Persistence = "persistence"
  pure val IndexedState = "indexedState"
  pure val KeyValueState = "keyValueState"
  pure val StableComponentIds = "stableComponentIds"
  pure val ConfigurationPersistence = "configurationPersistence"
  pure val Secrets = "secrets"
  pure val Identity = "identity"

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

  pure val MemoryStore = "memoryStore"
  pure val DurableStore = "durableStore"
  pure val IdentityProvider = "identityProvider"
  pure val SecretStore = "secretStore"

  pure def own(cap: Capability): Claim = { cap: cap, where: Component, name: "" }
  pure def onSlot(cap: Capability, slot: str): Claim = { cap: cap, where: Slot, name: slot }
  pure def port(name: str, direction: str, kind: str): Port = { name: name, direction: direction, kind: kind }

  // ------------------------------------------------------------------
  // The catalogue of kinds
  // ------------------------------------------------------------------

  pure val NO_CLAIMS: Set[Claim] = Set()
  pure val NO_PORTS: Set[Port] = Set()
  pure val NO_SLOTS: Set[str] = Set()

  pure def kindOf(kind: str): Kind =
    if (kind == "source") {
      role: Source,
      ports: Set(port("out", Output, Data)),
      slots: Set("admission"),
      provides: NO_CLAIMS,
      mayProvide: Set(own(Persistence)),
      requires: NO_CLAIMS,
      mayRequire: Set(onSlot(Persistence, "admission"), onSlot(IndexedState, "admission"), own(StableComponentIds)),
    } else if (kind == "query") {
      role: ContinuousModel,
      ports: Set(port("in", Input, Data), port("out", Output, Data), port("seed", Input, Bootstrap)),
      slots: Set("processing"),
      provides: NO_CLAIMS,
      mayProvide: Set(own(Persistence)),
      requires: Set(onSlot(IndexedState, "processing")),
      mayRequire: Set(onSlot(Persistence, "processing"), own(StableComponentIds)),
    } else if (kind == "reaction") {
      role: Reaction,
      ports: Set(port("in", Input, Data)),
      slots: NO_SLOTS,
      provides: NO_CLAIMS, mayProvide: NO_CLAIMS, requires: NO_CLAIMS, mayRequire: NO_CLAIMS,
    } else if (kind == "deliveryReaction") {
      role: Reaction,
      ports: Set(port("in", Input, Data)),
      slots: Set("delivery"),
      provides: NO_CLAIMS,
      mayProvide: NO_CLAIMS,
      requires: Set(onSlot(Persistence, "delivery"), onSlot(KeyValueState, "delivery")),
      mayRequire: NO_CLAIMS,
    } else if (kind == "procedureReaction") {
      role: Reaction,
      ports: Set(port("in", Input, Data)),
      slots: Set("delivery"),
      provides: NO_CLAIMS,
      mayProvide: NO_CLAIMS,
      requires: Set(own(StableComponentIds), onSlot(Persistence, "delivery"), onSlot(KeyValueState, "delivery")),
      mayRequire: Set(own(Identity)),
    } else if (kind == "bootstrapProvider") {
      role: BootstrapProvider,
      ports: Set(port("state", Output, Bootstrap)),
      slots: NO_SLOTS,
      provides: NO_CLAIMS, mayProvide: NO_CLAIMS, requires: NO_CLAIMS, mayRequire: NO_CLAIMS,
    } else {
      role: "",
      ports: NO_PORTS,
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
        provides: Set(own(Persistence)),
        requires: Set(onSlot(Persistence, "admission"), onSlot(IndexedState, "admission"), own(StableComponentIds)) }
    else if (kind == "query" and mode == "volatile")
      { known: true, provides: NO_CLAIMS, requires: NO_CLAIMS }
    else if (kind == "query" and mode == "persistent")
      { known: true,
        provides: Set(own(Persistence)),
        requires: Set(onSlot(Persistence, "processing"), own(StableComponentIds)) }
    else if (kind == "reaction" and mode == "plain")
      { known: true, provides: NO_CLAIMS, requires: NO_CLAIMS }
    else if (kind == "deliveryReaction" and mode == "delivery")
      { known: true, provides: NO_CLAIMS, requires: NO_CLAIMS }
    else if (kind == "procedureReaction" and mode == "identity")
      { known: true, provides: NO_CLAIMS, requires: Set(own(Identity)) }
    else if (kind == "bootstrapProvider" and mode == "plain")
      { known: true, provides: NO_CLAIMS, requires: NO_CLAIMS }
    else
      { known: false, provides: NO_CLAIMS, requires: NO_CLAIMS }

  pure val MODES = Set("volatile", "admitted", "persistent", "plain", "delivery", "identity")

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
  // The law and the two matches
  // ------------------------------------------------------------------

  pure def named(g: Graph, name: str): Set[ComponentEntry] = g.components.filter(e => e.name == name)
  pure def present(g: Graph, name: str): bool = g.components.exists(e => e.name == name)
  pure def resourcePresent(g: Graph, name: str): bool = g.resources.exists(r => r.name == name)
  pure def resourceClaims(g: Graph, name: str): Set[Capability] =
    g.resources.filter(r => r.name == name).map(r => resourceProvides(r.kind)).flatten()

  pure def requiredAt(e: ComponentEntry, where: str, name: str): Set[Capability] =
    declared(e.kind, e.mode).requires.filter(c => c.where == where and c.name == name).map(c => c.cap)

  // `check_dependency`: each capability required of a slot is provided by
  // the resource bound to it.
  pure def unmetSlot(g: Graph, e: ComponentEntry, b: Binding): Set[Capability] =
    requiredAt(e, Slot, b.slot).filter(cap => not(resourceClaims(g, b.resource).contains(cap)))

  // `environment`: what the host and the resources of the graph provide to
  // every component, with the law applied (`provided_closure`:
  // `configurationPersistence` gives stable IDs).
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
  // port that the kind does not have. The entry alone decides this.
  pure def ownEndWrong(e: ComponentEntry, k: Connection): bool = portKinds(e, Input, k.input) == Set()

  // The producer has the output port that the connection names, of the kind
  // of the subscriber's input port. It can be judged only while the producer
  // is present.
  pure def outputThere(g: Graph, e: ComponentEntry, k: Connection): bool =
    named(g, k.producer).forall(p => portKinds(p, Output, k.output) == portKinds(e, Input, k.input))

  pure def edges(g: Graph): Set[(str, str)] =
    g.components.map(e => e.inputs.map(k => (k.producer, e.name))).flatten()

  // Every pair joined by a path of connections. The connections of absent
  // producers count, so that an addition cannot close a cycle unseen. A path
  // that passes no component twice has at most as many connections as the
  // graph has components, so that many rounds find every pair.
  pure def reach(g: Graph): Set[(str, str)] =
    0.to(g.components.size()).fold(edges(g), (found, i) =>
      found.union(tuples(found, edges(g)).filter(p => p._1._2 == p._2._1).map(p => (p._1._1, p._2._2))))

  // ------------------------------------------------------------------
  // The check: the faults of an entry (T1)
  // ------------------------------------------------------------------

  // The scope capabilities that the host provides, with the law applied.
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
  pure val AbsentResource = "absent resource"
  // No resource of the graph provides a scope capability that a resource
  // can provide (`secrets`, `identity`).
  pure val ScopeNotProvided = "scope not provided"
  // The plugin of the component's kind is not installed. `part` is the kind.
  pure val PluginMissing = "plugin not installed"
  // A part is present and does not fit.
  pure val NoSuchOutput = "no such output"
  pure val SlotNotMet = "slot requirement not met"

  pure val PROBLEMS = Set(AbsentProducer, AbsentResource, ScopeNotProvided, PluginMissing,
    NoSuchOutput, SlotNotMet)
  // The problems whose `part` is a resource. The `part` of the others is a
  // component, a kind or empty.
  pure val ABOUT_A_RESOURCE = Set(AbsentResource, SlotNotMet)
  // The problems that keep a component from being built. The others keep it
  // from starting.
  pure val HOLDS_BUILD = Set(AbsentResource, SlotNotMet, ScopeNotProvided, PluginMissing)

  pure val NO_FINDINGS: Set[Finding] = Set()

  pure def finding(at: str, problem: str, part: str, needs: str): Finding =
    { at: at, problem: problem, part: part, needs: needs,
      holds: if (HOLDS_BUILD.contains(problem)) "build" else "start" }

  // The findings of one input: its producer is absent, or is present and
  // does not have the port.
  pure def inputFindings(g: Graph, e: ComponentEntry, k: Connection): Set[Finding] =
    if (not(present(g, k.producer))) Set(finding(e.name, AbsentProducer, k.producer, ""))
    else if (not(outputThere(g, e, k))) Set(finding(e.name, NoSuchOutput, k.producer, k.output))
    else NO_FINDINGS

  pure def slotFindings(g: Graph, e: ComponentEntry, b: Binding): Set[Finding] =
    if (not(resourcePresent(g, b.resource))) Set(finding(e.name, AbsentResource, b.resource, ""))
    else unmetSlot(g, e, b).map(cap => finding(e.name, SlotNotMet, b.resource, cap))

  // Every finding at one component.
  pure def findingsAt(g: Graph, e: ComponentEntry): Set[Finding] =
    e.inputs.map(k => inputFindings(g, e, k)).flatten()
      .union(e.slots.map(b => slotFindings(g, e, b)).flatten())
      .union(unmetScope(g, e).intersect(FROM_A_RESOURCE).map(cap => finding(e.name, ScopeNotProvided, "", cap)))
      .union(if (g.missing.contains(e.kind)) Set(finding(e.name, PluginMissing, e.kind, "")) else NO_FINDINGS)

  // V2: what needs fixing in a graph.
  pure def findings(g: Graph): Set[Finding] = g.components.map(e => findingsAt(g, e)).flatten()

  // A component that waits for nothing.
  pure def satisfied(g: Graph, e: ComponentEntry): bool = findingsAt(g, e) == Set()

  // ------------------------------------------------------------------
  // What a component needs, stated the other way round
  // ------------------------------------------------------------------

  // The connection can be bound: its producer is present and has the output
  // port, of the kind of the input port.
  pure def bindable(g: Graph, e: ComponentEntry, k: Connection): bool =
    present(g, k.producer) and outputThere(g, e, k)

  // The component's object can be built: the plugin of its kind is
  // installed, every slot has a resource that provides what the slot
  // requires, and the scope provides what the component requires of it.
  pure def canBuild(g: Graph, e: ComponentEntry): bool = and {
    not(g.missing.contains(e.kind)),
    e.slots.forall(b => resourcePresent(g, b.resource)
      and requiredAt(e, Slot, b.slot).subseteq(resourceClaims(g, b.resource))),
    requiredAt(e, Component, "").intersect(SCOPE).subseteq(environment(g)),
  }

  // The component can start: every input can be bound.
  pure def canStart(g: Graph, e: ComponentEntry): bool = e.inputs.forall(k => bindable(g, e, k))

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

  // [K4] An instance's claims lie within its kind's lists, and the lists do not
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

  // [K4] A claim is at the component, or at a slot that the kind has.
  val claimsAtSitesOfTheKind = KINDS.forall(name => {
    val kind = kindOf(name)
    kind.provides.union(kind.mayProvide).union(kind.requires).union(kind.mayRequire).forall(c => or {
      c.where == Component and c.name == "",
      c.where == Slot and kind.slots.contains(c.name),
    })
  })

  // [K3] `validate_role`: the ports of each role.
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

  // [K1] Every part of the graph has a name of its own.
  val namesAreUnique = and {
    graph.components.forall(a => graph.components.forall(b => a.name == b.name implies a == b)),
    graph.resources.forall(a => graph.resources.forall(b => a.name == b.name implies a == b)),
  }

  // [T1] No entry of the graph has a fault of its own, and the graph has no
  // cycle, also after a removal. So the graph, validated as a definition on
  // its own, is accepted while every plugin is installed.
  val acceptedEntriesHaveNoFault = refusals(graph) == Set()

  // [T1] A change is refused only when the entry that it applies has a
  // fault. The answer also names the other components of a cycle that the
  // entry closes. A change of a resource is never refused.
  val refusedOnlyForItsOwnEntry = not(last.answer.accepted) implies and {
    last.part == "component",
    last.answer.refused.exists(r => r.at == last.name),
    last.answer.refused.forall(r => r.at == last.name or r.rule == "cycle"),
  }

  // [K2] What can connect to what: a connection that can be bound joins an
  // output port of the producer to an input port of the subscriber, of one
  // port kind.
  val connectionsJoinOutputToInput = bound.forall(ek =>
    named(graph, ek._2.producer).forall(p => and {
      portKinds(p, Output, ek._2.output) != Set(),
      portKinds(p, Output, ek._2.output) == portKinds(ek._1, Input, ek._2.input),
    }))

  // [K3] A source has no producer. A reaction has no subscriber that can be
  // bound.
  val rolesConnectTheRightWay = and {
    connections.forall(ek => kindOf(ek._1.kind).role != Source and kindOf(ek._1.kind).role != BootstrapProvider),
    bound.forall(ek => named(graph, ek._2.producer).forall(p => kindOf(p.kind).role != Reaction)),
  }

  // A ring of `n` components: each reads the one before it, and the first
  // reads the last.
  pure val RING: List[str] = List("r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7")
  pure def ring(n: int): Graph = { ...EMPTY, components: 0.to(n - 1).map(i =>
    { name: RING[i], kind: "", mode: "", slots: Set(),
      inputs: Set({ producer: RING[(i + n - 1) % n], output: "", input: "" }) }) }

  // [K6] A ring is a cycle, whatever its length: the search follows a path
  // as far as the graph has components. The property reads no state.
  val aRingOfAnyLengthIsACycle = 1.to(8).forall(n =>
    ring(n).components.forall(e => reach(ring(n)).contains((e.name, e.name))) and hasCycle(ring(n).components))

  // [K6] The connections of the graph have no cycle.
  val noCycle = graph.components.forall(e => not(reach(graph).contains((e.name, e.name))))

  // [D1, T2] No component waits without a finding, and no finding is at a
  // component that has what it needs. A component can be built exactly when
  // it has no finding that holds its build, and it can start exactly when
  // it has no finding that holds its start.
  val noSilentWait = graph.components.forall(e => and {
    canBuild(graph, e) == not(findingsAt(graph, e).exists(f => f.holds == "build")),
    canStart(graph, e) == not(findingsAt(graph, e).exists(f => f.holds == "start")),
  })

  // [D2] A finding says what is wrong. An absent part is named and is
  // absent. A part that does not fit is named and is present, and the
  // finding says what it must provide.
  val findingSaysWhatIsWrong = findings(graph).forall(f => and {
    present(graph, f.at),
    PROBLEMS.contains(f.problem),
    (f.holds == "build") == HOLDS_BUILD.contains(f.problem),
    (f.holds == "start") == not(HOLDS_BUILD.contains(f.problem)),
    f.problem == AbsentProducer implies (f.part != "" and not(present(graph, f.part)) and f.needs == ""),
    f.problem == AbsentResource implies (f.part != "" and not(resourcePresent(graph, f.part)) and f.needs == ""),
    f.problem == NoSuchOutput implies (present(graph, f.part) and f.part != f.at and f.needs != ""),
    f.problem == SlotNotMet implies (resourcePresent(graph, f.part) and f.needs != ""),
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
    c.part == "resource" and f.problem == ScopeNotProvided,
  }
  // [D3] A finding comes and goes only with a change of the component that it is at or of a part that it names.
  val findingChangesOnlyWithItsParts = findings(before).union(findings(graph)).forall(f =>
    not(touches(f, last)) implies (findings(before).contains(f) == findings(graph).contains(f)))

  // [V1, T4] The answer of validation is what then happened. An accepted change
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
  // [T1] A refused change changes nothing.
  val refusedChangeChangesNothing = not(last.answer.accepted) implies graph == before
  // [T3] A removal is never refused.
  val removalNeverRefused = last.op == "remove" implies last.answer.accepted

  // [T2] A plugin that goes away or returns is never refused, and it changes
  // no entry and no resource of the graph.
  val pluginChangeKeepsTheDefinition = last.part == "plugin" implies and {
    last.answer.accepted,
    graph.components == before.components,
    graph.resources == before.resources,
  }
  // [T1] No entry enters the graph, and none is updated, while the plugin of
  // its kind is not installed.
  val noEntryAppliedWithoutItsPlugin =
    graph.components.exclude(before.components).forall(e => not(graph.missing.contains(e.kind)))
  // [T2] A missing plugin holds the build of the components of its kind, and
  // of no other component.
  val missingPluginHoldsOnlyItsKind = graph.components.forall(e =>
    findingsAt(graph, e).exists(f => f.problem == PluginMissing) == graph.missing.contains(e.kind))

  // [D1, K5] A component that waits for nothing has everything it requires: each
  // input has its producer, with the output port of the kind of the input
  // port, each required slot has a resource that provides what the slot
  // requires, and the scope provides what the component requires of it.
  val satisfiedHasAllItRequires = graph.components.forall(e => satisfied(graph, e) implies and {
    e.inputs.forall(k => named(graph, k.producer).exists(p => and {
      portKinds(p, Output, k.output) != Set(),
      portKinds(p, Output, k.output) == portKinds(e, Input, k.input),
    })),
    declared(e.kind, e.mode).requires.forall(c => c.where == Slot implies
      e.slots.exists(b => b.slot == c.name and resourceClaims(graph, b.resource).contains(c.cap))),
    unmetScope(graph, e) == Set(),
  })

  // ------------------------------------------------------------------
  // Properties that read the entries and the kinds only
  // ------------------------------------------------------------------
  // They do not call the functions of the check and of the match, so they
  // notice when one of those functions is wrong.

  // The scope capabilities that the host gives: those it provides, and
  // stable IDs when it provides `configurationPersistence` (the law).
  pure def hostGives(cap: Capability): bool = or {
    HOST.contains(cap),
    cap == StableComponentIds and HOST.contains(ConfigurationPersistence),
  }
  // The scope gives a capability: the host gives it, or it is one that a
  // resource can provide and a resource of the graph provides it.
  pure def scopeGives(g: Graph, cap: Capability): bool = or {
    hostGives(cap),
    FROM_A_RESOURCE.contains(cap) and g.resources.exists(r => resourceProvides(r.kind).contains(cap)),
  }
  // What an entry requires: the claims of its kind and those of its setting.
  pure def claimsOf(e: ComponentEntry): Set[Claim] =
    kindOf(e.kind).requires.union(turnedOn(e.kind, e.mode).requires)
  pure def scopeClaimsOf(e: ComponentEntry): Set[Capability] =
    claimsOf(e).filter(c => c.where == Component and SCOPE.contains(c.cap)).map(c => c.cap)
  // The producer `p` has the output port that the connection names, of the
  // kind of the input port.
  pure def hasTheOutput(p: ComponentEntry, e: ComponentEntry, k: Connection): bool =
    kindOf(p.kind).ports.exists(o => o.direction == Output and o.name == k.output
      and kindOf(e.kind).ports.exists(i => i.direction == Input and i.name == k.input and i.kind == o.kind))
  // Some of the components form a cycle: there is a group in which each one
  // reads a component of the same group.
  pure def hasCycle(components: Set[ComponentEntry]): bool =
    components.powerset().exists(group => group != Set()
      and group.forall(e => e.inputs.exists(k => group.exists(p => p.name == k.producer))))
  // The entry has the fault that the rule names, when it is applied to the
  // graph `g`. These are the faults of T1, and there is no other.
  pure def hasFault(g: Graph, e: ComponentEntry, rule: str): bool =
    if (rule == "kind") not(turnedOn(e.kind, e.mode).known)
    else if (rule == "slot") or {
      e.slots.exists(b => not(b.slot.in(kindOf(e.kind).slots))),
      claimsOf(e).exists(c => c.where == Slot and e.slots.forall(b => b.slot != c.name)),
    }
    else if (rule == "ports")
      e.inputs.exists(k => kindOf(e.kind).ports.forall(p => p.direction != Input or p.name != k.input))
    else if (rule == "scope")
      scopeClaimsOf(e).exists(cap => not(FROM_A_RESOURCE.contains(cap)) and not(hostGives(cap)))
    else if (rule == "cycle") hasCycle(g.components.filter(x => x.name != e.name).union(Set(e)))
    else if (rule == "plugin") g.missing.contains(e.kind)
    else false

  // [T1] Every entry of the graph follows its kind. Its setting exists. The
  // kind has each slot that it binds, and each required slot is bound. The
  // kind has each input port that it connects. The host gives what only the
  // host can give.
  val entriesFollowTheirKind = graph.components.forall(e =>
    Set("kind", "slot", "ports", "scope").forall(rule => not(hasFault(graph, e, rule))))

  // [T1, T2] A change is refused only for a fault that T1 lists, and the
  // entry really has each fault that the answer gives for it. So a part that
  // is absent, or that does not fit, is never the reason.
  val refusedOnlyForARealFault = not(last.answer.accepted) implies
    COMPONENT_MENU.exists(e => e.name == last.name
      and last.answer.refused.forall(r => r.at == last.name implies hasFault(before, e, r.rule)))

  // [K6] No group of components reads only itself in a circle: in every group
  // there is a component that reads no component of the group.
  val everyGroupHasAFirst = not(hasCycle(graph.components))

  // [K2, D2] What a finding says is missing is really missing. The producer
  // does not have the output port, of the kind of the input port. The
  // resource does not provide the capability, and a slot that is bound to it
  // requires it. The scope does not give the capability, and the component
  // requires it.
  val findingNamesOnlyWhatIsMissing = findings(graph).forall(f =>
    graph.components.filter(e => e.name == f.at).forall(e => and {
      f.problem == NoSuchOutput implies e.inputs.exists(k => k.producer == f.part and k.output == f.needs
        and graph.components.forall(p => p.name == f.part implies not(hasTheOutput(p, e, k)))),
      f.problem == SlotNotMet implies and {
        e.slots.exists(b => b.resource == f.part and claimsOf(e).contains(onSlot(f.needs, b.slot))),
        graph.resources.forall(r => r.name == f.part implies not(resourceProvides(r.kind).contains(f.needs))),
      },
      f.problem == ScopeNotProvided implies (scopeClaimsOf(e).contains(f.needs) and not(scopeGives(graph, f.needs))),
    }))

  // [K5, D1] A component is matched against what its scope really gives. For
  // each capability that it requires of its scope, it has a finding exactly
  // when neither the host nor a resource of the graph gives it.
  val scopeIsWhatHostAndResourcesGive = graph.components.forall(e =>
    scopeClaimsOf(e).forall(cap => scopeGives(graph, cap)
      == not(findingsAt(graph, e).exists(f => f.problem == ScopeNotProvided and f.needs == cap))))

  // [V2, D1] The list of what needs fixing leaves out no component that
  // waits, and has none that does not. It has a finding that holds the build
  // of a component exactly when the component cannot be built, and one that
  // holds its start exactly when it cannot start.
  val listNamesEveryWait = graph.components.forall(e => and {
    findings(graph).exists(f => f.at == e.name and f.holds == "build") == not(canBuild(graph, e)),
    findings(graph).exists(f => f.at == e.name and f.holds == "start") == not(canStart(graph, e)),
  })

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
  val witnessNoWaitForResource = not(waitsFor(AbsentResource))
  val witnessNoWaitForScope = not(waitsFor(ScopeNotProvided))
  // T2: a component waits for a part that is present and does not fit.
  val witnessNoWaitForOutput = not(waitsFor(NoSuchOutput))
  val witnessNoWaitForSlotRequirement = not(waitsFor(SlotNotMet))
  // T1: each fault of an entry is refused.
  val witnessNoRefusedKind = not(refusedFor("kind"))
  val witnessNoRefusedSlot = not(refusedFor("slot"))
  val witnessNoRefusedPorts = not(refusedFor("ports"))
  val witnessNoRefusedCycle = not(refusedFor("cycle"))
  val witnessNoRefusedScope = not(refusedFor("scope"))
  // A component is joined to the bootstrap provider that it names, and it
  // waits for nothing.
  val witnessNoBootstrapConnection =
    not(connections.exists(ek => portKinds(ek._1, Input, ek._2.input) == Set(Bootstrap)
      and present(graph, ek._2.producer) and satisfied(graph, ek._1)))
  // An accepted removal makes a component wait that waited for nothing.
  val witnessNoRemovalMakesWait =
    not(last.op == "remove" and graph.components.exists(e => isSatisfied(before, e.name) and not(satisfied(graph, e))))
  // The update of another part is accepted, and it makes a component wait
  // that waited for nothing. The answer says so.
  val witnessNoUpdateMakesAnotherWait =
    not(last.op == "apply" and last.existed and last.answer.accepted
      and last.answer.made.exists(f => f.at != last.name and isSatisfied(before, f.at)))
  // A connection names an output port that its producer does not have. It
  // is accepted while the producer is absent. The producer is added and
  // accepted, and the component waits on, for a new reason.
  val witnessNoAdditionLeavesWaiting =
    not(last.op == "apply" and not(last.existed) and last.part == "component" and last.answer.accepted
      and last.answer.cleared.exists(f => f.problem == AbsentProducer and f.part == last.name
        and last.answer.made.exists(m => m.at == f.at and m.part == last.name)))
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
  // The law: a component requires stable IDs and waits for nothing, and the
  // host gives them only through `configurationPersistence`.
  val witnessNoStableIdsByTheLaw =
    not(graph.components.exists(e => scopeClaimsOf(e).contains(StableComponentIds) and satisfied(graph, e))
      and not(HOST.contains(StableComponentIds)))
  // The graph as it is stored, validated as a new definition, is refused
  // while a plugin of one of its kinds is missing.
  val witnessNoStoredDefinitionRefusedAsNew =
    not(waitsFor(PluginMissing) and validate(EMPTY, graph).refused.exists(r => r.rule == "plugin"))
  // V1: a whole definition with a component that waits is accepted, and the
  // answer of its validation lists the finding.
  val witnessNoDefinitionValidatedWithFindings =
    not(graph.components.size() >= 2 and validate(EMPTY, graph).accepted and validate(EMPTY, graph).made != Set())
}

// ----------------------------------------------------------------------
// Instances
// ----------------------------------------------------------------------

// A source, a query and a reaction in a chain, with one state store. The
// menu has a volatile and an admitted source, a volatile and a persistent
// query, a reaction that claims nothing and a delivery reaction, and a
// memory and a durable store. No entry of the menu has a fault of its own,
// so no change is refused.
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
// check: graph_topology_chain invariant refusedChangeChangesNothing holds
// check: graph_topology_chain invariant removalNeverRefused holds
// check: graph_topology_chain invariant entriesFollowTheirKind holds
// check: graph_topology_chain invariant everyGroupHasAFirst holds
// check: graph_topology_chain invariant findingNamesOnlyWhatIsMissing holds
// check: graph_topology_chain invariant scopeIsWhatHostAndResourcesGive holds
// check: graph_topology_chain invariant listNamesEveryWait holds
// check: graph_topology_chain invariant witnessNoSatisfiedChain violated -- witness
// check: graph_topology_chain invariant witnessNoWaitForProducer violated -- witness
// check: graph_topology_chain invariant witnessNoWaitForResource violated -- witness
// check: graph_topology_chain invariant witnessNoWaitForSlotRequirement violated -- witness: a persistent query waits while its store does not provide `persistence`
// check: graph_topology_chain invariant witnessNoRemovalMakesWait violated -- witness: any part can be removed, and the components that named it wait
// check: graph_topology_chain invariant witnessNoUpdateMakesAnotherWait violated -- witness: the update of a store is accepted, and a component that waited for nothing now waits; the answer to the update lists the finding
// check: graph_topology_chain invariant witnessNoFindingClearedByItsPart violated -- witness: a change of the part that a finding names clears it
// check: graph_topology_chain invariant witnessNoFindingClearedAtItself violated -- witness: a change of the component that waits clears its finding
// check: graph_topology_chain invariant witnessNoDefinitionValidatedWithFindings violated -- witness: a whole definition is accepted with a component that waits, and its validation lists the finding
module graph_topology_chain {
  import graph_topology(
    COMPONENT_MENU = Set(
      { name: "src", kind: "source", mode: "volatile", inputs: Set(), slots: Set() },
      { name: "src", kind: "source", mode: "admitted", inputs: Set(), slots: Set({ slot: "admission", resource: "store" }) },
      { name: "q", kind: "query", mode: "volatile", inputs: Set({ producer: "src", output: "out", input: "in" }), slots: Set({ slot: "processing", resource: "store" }) },
      { name: "q", kind: "query", mode: "persistent", inputs: Set({ producer: "src", output: "out", input: "in" }), slots: Set({ slot: "processing", resource: "store" }) },
      { name: "r", kind: "reaction", mode: "plain", inputs: Set({ producer: "q", output: "out", input: "in" }), slots: Set() },
      { name: "r", kind: "deliveryReaction", mode: "delivery", inputs: Set({ producer: "q", output: "out", input: "in" }), slots: Set({ slot: "delivery", resource: "store" }) }
    ),
    RESOURCE_MENU = Set({ name: "store", kind: "memoryStore" }, { name: "store", kind: "durableStore" }),
    HOST = Set("stableComponentIds"),
    PLUGINS_THAT_GO = Set(),
    MAX_CHANGES = 5
  ).*
}

// A source and a stored-procedure reaction that requires `identity` of its
// scope, with a durable store and an identity provider.
// check: graph_topology_scope invariant acceptedEntriesHaveNoFault holds
// check: graph_topology_scope invariant refusedOnlyForItsOwnEntry holds
// check: graph_topology_scope invariant noSilentWait holds
// check: graph_topology_scope invariant findingSaysWhatIsWrong holds
// check: graph_topology_scope invariant findingChangesOnlyWithItsParts holds
// check: graph_topology_scope invariant answerMatchesTheGraph holds
// check: graph_topology_scope invariant satisfiedHasAllItRequires holds
// check: graph_topology_scope invariant refusedChangeChangesNothing holds
// check: graph_topology_scope invariant removalNeverRefused holds
// check: graph_topology_scope invariant entriesFollowTheirKind holds
// check: graph_topology_scope invariant findingNamesOnlyWhatIsMissing holds
// check: graph_topology_scope invariant scopeIsWhatHostAndResourcesGive holds
// check: graph_topology_scope invariant listNamesEveryWait holds
// check: graph_topology_scope invariant witnessNoWaitForScope violated -- witness
// check: graph_topology_scope invariant witnessNoFindingClearedByItsPart violated -- witness: an identity provider is added, and the reaction that waited for `identity` waits for nothing
// check: graph_topology_scope invariant witnessNoRemovalMakesWait violated -- witness: any part can be removed, and the components that named it wait
module graph_topology_scope {
  import graph_topology(
    COMPONENT_MENU = Set(
      { name: "src", kind: "source", mode: "volatile", inputs: Set(), slots: Set() },
      { name: "src", kind: "source", mode: "admitted", inputs: Set(), slots: Set({ slot: "admission", resource: "store" }) },
      { name: "r", kind: "procedureReaction", mode: "identity", inputs: Set({ producer: "src", output: "out", input: "in" }), slots: Set({ slot: "delivery", resource: "store" }) }
    ),
    RESOURCE_MENU = Set({ name: "store", kind: "durableStore" }, { name: "idp", kind: "identityProvider" }),
    HOST = Set("stableComponentIds"),
    PLUGINS_THAT_GO = Set(),
    MAX_CHANGES = 5
  ).*
}

// Entries with a fault of their own, which the check must refuse, on a host
// that provides nothing: a setting that does not exist, a slot the kind does
// not have, a source with an input, a cycle, and a source that needs stable
// IDs. And entries that are accepted and wait: a bootstrap output joined to
// a data input, and a reaction named as a producer. One entry of the query
// names a bootstrap provider and nothing else.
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
// check: graph_topology_shapes invariant refusedChangeChangesNothing holds
// check: graph_topology_shapes invariant removalNeverRefused holds
// check: graph_topology_shapes invariant entriesFollowTheirKind holds
// check: graph_topology_shapes invariant refusedOnlyForARealFault holds
// check: graph_topology_shapes invariant everyGroupHasAFirst holds
// check: graph_topology_shapes invariant findingNamesOnlyWhatIsMissing holds
// check: graph_topology_shapes invariant scopeIsWhatHostAndResourcesGive holds
// check: graph_topology_shapes invariant listNamesEveryWait holds
// check: graph_topology_shapes invariant witnessNoBootstrapConnection violated -- witness
// check: graph_topology_shapes invariant witnessNoRefusedKind violated -- witness
// check: graph_topology_shapes invariant witnessNoRefusedSlot violated -- witness
// check: graph_topology_shapes invariant witnessNoRefusedPorts violated -- witness
// check: graph_topology_shapes invariant witnessNoRefusedCycle violated -- witness
// check: graph_topology_shapes invariant witnessNoRefusedScope violated -- witness
// check: graph_topology_shapes invariant witnessNoWaitForOutput violated -- witness: a query waits while the component that it names as its producer has no data output
// check: graph_topology_shapes invariant witnessNoAdditionLeavesWaiting violated -- witness: a component that waits for a producer does not decide what that producer may be; a connection that names an output port of the wrong kind is accepted while its producer is absent, and when the producer is added, the addition is accepted and the subscriber waits for a new reason
module graph_topology_shapes {
  import graph_topology(
    COMPONENT_MENU = Set(
      { name: "boot", kind: "bootstrapProvider", mode: "plain", inputs: Set(), slots: Set() },
      { name: "q", kind: "query", mode: "volatile", inputs: Set({ producer: "boot", output: "state", input: "seed" }), slots: Set({ slot: "processing", resource: "store" }) },
      { name: "q", kind: "query", mode: "volatile", inputs: Set({ producer: "boot", output: "state", input: "in" }), slots: Set({ slot: "processing", resource: "store" }) },
      { name: "q", kind: "query", mode: "volatile", inputs: Set({ producer: "q2", output: "out", input: "in" }), slots: Set({ slot: "processing", resource: "store" }) },
      { name: "q", kind: "query", mode: "volatile", inputs: Set({ producer: "q2", output: "out", input: "in" }), slots: Set({ slot: "delivery", resource: "store" }) },
      { name: "q2", kind: "query", mode: "volatile", inputs: Set({ producer: "q", output: "out", input: "in" }), slots: Set({ slot: "processing", resource: "store" }) },
      { name: "q2", kind: "query", mode: "volatile", inputs: Set({ producer: "r", output: "out", input: "in" }), slots: Set({ slot: "processing", resource: "store" }) },
      { name: "r", kind: "reaction", mode: "plain", inputs: Set({ producer: "q", output: "out", input: "in" }), slots: Set() },
      { name: "src", kind: "source", mode: "persistent", inputs: Set(), slots: Set() },
      { name: "src", kind: "source", mode: "admitted", inputs: Set(), slots: Set({ slot: "admission", resource: "store" }) },
      { name: "src", kind: "source", mode: "volatile", inputs: Set({ producer: "q", output: "out", input: "in" }), slots: Set() }
    ),
    RESOURCE_MENU = Set({ name: "store", kind: "memoryStore" }),
    HOST = Set(),
    PLUGINS_THAT_GO = Set(),
    MAX_CHANGES = 4
  ).*
}

// A source and a reaction whose plugin can go away and return. The reaction
// has two entries, one that reads the source and one that reads nothing, so
// that an update of it can be tried while its plugin is missing.
// check: graph_topology_plugin invariant acceptedEntriesHaveNoFault holds
// check: graph_topology_plugin invariant refusedOnlyForItsOwnEntry holds
// check: graph_topology_plugin invariant noSilentWait holds
// check: graph_topology_plugin invariant findingSaysWhatIsWrong holds
// check: graph_topology_plugin invariant findingChangesOnlyWithItsParts holds
// check: graph_topology_plugin invariant answerMatchesTheGraph holds
// check: graph_topology_plugin invariant satisfiedHasAllItRequires holds
// check: graph_topology_plugin invariant refusedChangeChangesNothing holds
// check: graph_topology_plugin invariant removalNeverRefused holds
// check: graph_topology_plugin invariant refusedOnlyForARealFault holds
// check: graph_topology_plugin invariant listNamesEveryWait holds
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
      { name: "r", kind: "reaction", mode: "plain", inputs: Set({ producer: "src", output: "out", input: "in" }), slots: Set() },
      { name: "r", kind: "reaction", mode: "plain", inputs: Set(), slots: Set() }
    ),
    RESOURCE_MENU = Set({ name: "store", kind: "memoryStore" }),
    HOST = Set(),
    PLUGINS_THAT_GO = Set("reaction"),
    MAX_CHANGES = 5
  ).*
}

// A host that gives stable IDs only through `configurationPersistence`, with
// a source that requires them. And a reaction with a slot that its kind does
// not have, which the check must refuse: its kind requires no slot, so
// nothing else is wrong with it. Three changes reach the whole graph: the
// store, the source and the reaction.
// check: graph_topology_law invariant entriesFollowTheirKind holds
// check: graph_topology_law invariant aRingOfAnyLengthIsACycle holds
// check: graph_topology_law invariant refusedOnlyForARealFault holds
// check: graph_topology_law invariant noSilentWait holds
// check: graph_topology_law invariant satisfiedHasAllItRequires holds
// check: graph_topology_law invariant scopeIsWhatHostAndResourcesGive holds
// check: graph_topology_law invariant witnessNoStableIdsByTheLaw violated -- witness: a source that requires stable IDs waits for nothing on a host that provides `configurationPersistence` and does not name stable IDs
// check: graph_topology_law invariant witnessNoRefusedSlot violated -- witness: an entry with a slot that its kind does not have is refused, also when no required slot is unbound
module graph_topology_law {
  import graph_topology(
    COMPONENT_MENU = Set(
      { name: "src", kind: "source", mode: "admitted", inputs: Set(), slots: Set({ slot: "admission", resource: "store" }) },
      { name: "r", kind: "reaction", mode: "plain", inputs: Set({ producer: "src", output: "out", input: "in" }), slots: Set({ slot: "delivery", resource: "store" }) }
    ),
    RESOURCE_MENU = Set({ name: "store", kind: "durableStore" }),
    HOST = Set("configurationPersistence"),
    PLUGINS_THAT_GO = Set(),
    MAX_CHANGES = 3
  ).*
}
