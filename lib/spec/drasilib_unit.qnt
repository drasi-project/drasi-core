// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// DrasiLib as a unit: what a host is promised by one DrasiLib instance. The
// host is Drasi Server, a worker, or a program of its own. It builds the
// instance, starts and stops it, gives it definitions, and reads its status.
// It does not see inside the graph.
//
// This model states a design, like `component_state.qnt`. It was written
// from rules that were agreed with the project's owner, not from DrasiLib's
// code. DrasiLib follows it, and differs from it in places (see "Where
// DrasiLib differs today" below). `unit_change.qnt` carries the steps of this
// model out on the components of `component_state.qnt`.
//
// What it describes:
// - U1. The instance. A graph is inside one DrasiLib instance and lives as
//   long as it. The instance is built, started and stopped any number of
//   times, and shut down. A shut-down instance does not run again, and it
//   has no object. A shutdown carries out each removal that was accepted,
//   also one that has failed before: the component is told to erase its
//   data. It does not carry out a removal that an open change holds back,
//   because that change was not applied. A start starts each component that
//   is to run by its definition (`AUTO_START`). A stop stops every component
//   and keeps the objects. A new process builds a new instance: from the
//   configuration store when the store keeps the configuration on disk
//   (`PERSISTENT`), and from the builder's definition (`FIRST`) when it does
//   not.
// - U2. A change. Every change of the graph is a definition. DrasiLib
//   checks it before it stores anything. A definition with a fault of its
//   own is refused whole, and so is a request for a revision that the
//   configuration has left. A refusal stores nothing and uses no revision.
//   A definition is not refused because a part is absent: it is accepted and
//   the component waits. An accepted definition is stored in one step with a
//   new revision and one journal entry. Journal entries do not change. A
//   request that is sent twice is accepted one time, and a definition that
//   changes nothing gets no revision. A start, a stop and a retry of one
//   component are operations: they are not stored and get no revision. After
//   a failed creation a start is refused, and the retry is the request. An
//   operation that asks for what is already so is answered with success and
//   changes nothing.
// - U3. Carrying a change out. The plan follows from the accepted
//   configuration and the objects that the graph has. A new component is
//   built. A removed component is stopped, disposed and erased. When that
//   fails, the component stays until a retry, also when the part that it was
//   built with goes away. It holds that part until then, so the part does not
//   come back before. A changed component gets its update on the same object
//   (`InPlace`, `Restart`) or as a new object (`Recreate`). The status
//   is Changing while the graph has a step of its own to take, and then
//   Settled. Settled does not mean that the graph works: the list of what
//   needs fixing names each component that is not as the configuration says,
//   with the cause.
// - U4. An update that fails. An object that refuses or fails its update is
//   an error of the component: the component is Failed with the cause, the
//   accepted configuration stays accepted, and the rest goes on. A component
//   at rest becomes Failed directly, and no hook is called: the table of
//   `component_state.qnt` has that change of state. The object
//   is not started again and the graph takes no other step for it. A later
//   definition that changes the component builds it anew.
// - U5. Best effort or all-or-nothing. Each definition says which. A
//   best-effort change is carried out one component at a time and nothing
//   is put back. An all-or-nothing change is one bundle. DrasiLib prepares
//   it: it builds each new object as a staged object and asks each object
//   that gets an update on itself if it can take the update. The
//   preparation is isolated from the running graph: nothing of the change
//   reaches a component before DrasiLib applies it. A component that is in
//   the graph and is not built yet is a part of the running graph: while
//   the change is prepared it stays as it is, and the graph builds it from
//   the settings from before the change. Then DrasiLib applies the bundle,
//   and a component that still has no object is built with the settings of
//   the change. If a part fails before the removals begin, DrasiLib puts the
//   previous configuration back as a new revision, with a journal entry that
//   reverses the entry of the change. The promise is about the
//   configuration: after a put-back a component can be Failed. A component
//   that could not be built before the change is built again when DrasiLib had
//   begun to apply the change: an object that it got with the settings of the
//   change goes, and the graph builds it from its settings from before the
//   change. A put-back before that leaves it as it was: its creation is still
//   failed, and a retry is the way out. The removals are last, and a
//   change is not put back after they begin, so a put-back erases no data. A
//   component that fails after it got the settings of the change fails the
//   change. A component that was Failed before DrasiLib began to apply the
//   change does not: it stays Failed. A wait is not a failure: the change
//   stays open until the part arrives, its time limit passes or the host
//   withdraws it. Every all-or-nothing change has a time limit: DrasiLib uses
//   a default when the request gives none. So an open change always has an
//   end, and the status is Changing while a change is open. While a change is
//   open DrasiLib refuses another definition. A new instance that finds an
//   open change in the store puts it back.
// - U6. Active and staged objects. A node holds at most two objects of its
//   component. The active object is the component: its state is the state of
//   the component. The staged object is built and is not started. A switch
//   stops the active object, makes the staged object the active one and
//   starts it. The other object is disposed when the switch is done. In an
//   open all-or-nothing change the object of the previous configuration is
//   kept until the change is applied, so that a put-back is a switch back.
//   A component that an all-or-nothing change adds gets its node at once, or as
//   soon as no component after it works for a removal (`unit_change`, rule H6):
//   the node holds the prepared object as its staged object and is Pending
//   until the change is applied, and a put-back removes it.
//   Every update that needs a new object goes through the staged object. In
//   a best-effort change, when the new object cannot be built, the active
//   object keeps its old settings and the component is in the list of what
//   needs fixing. A staged object is not in the configuration, in the store
//   or in an export.
// - U7. Supplied objects. A program can hand DrasiLib an object that it
//   built, in the same request as a definition. The object is not started:
//   the graph initializes, starts, stops and disposes it. DrasiLib cannot
//   build it again. From that request the instance does not keep its
//   configuration: the store keeps the configuration of the revision before,
//   and a new instance starts there. Keeping does not start again in the
//   same instance. Data that a component keeps on disk stays. The next
//   instance erases the data of each component that is not in its
//   configuration.
// - U8. Snapshots and export. A snapshot is a named copy of the
//   configuration that does not change. A host can apply a snapshot at any
//   time: that is a definition like any other, with a new revision. An
//   export is the accepted configuration. An instance that holds a supplied
//   object gives no export and takes no snapshot.
//
// What DrasiLib has today. Read in the code on 2027-01-01:
// - `DrasiLib::start`, `stop` and `shutdown` (lib/src/lib_core.rs), and
//   `running` in the answer of `DrasiLib::status` (`InstanceStatus`,
//   lib/src/status.rs). When a component does not start, `start` returns
//   `DrasiError::PartialStart` with the names of the failed components
//   (lib/src/error.rs).
// - `DrasiLib::apply` and `DrasiLib::preview` (lib/src/lib_core/api.rs). What
//   is not in the definition is a word of the call (`ChangeRequest`,
//   lib/src/management/request.rs): `request_id`, `expected_revision`,
//   `best_effort`, `all_or_nothing` with its time limit, `drain_then_stop` and
//   `stop_at_once` for how the change stops components, and
//   `ending_persistence` (U7). `DrasiLib::withdraw` puts an open change back.
// - A supplied object comes as an entry with an object (`Entry::object`,
//   components/contracts/src/definition/object.rs), in `DrasiLib::add_source`,
//   `add_continuous_model` and `add_reaction` (lib/src/lib_core/api.rs;
//   lib/src/application/supplied.rs).
// - `ConfigurationStore` (`is_persistent`) and its `ConfigurationSession`
//   (`initialize_if_absent`, `commit`, `complete_updates`, `end_change`;
//   lib/src/management/store.rs), and the journal
//   (lib/src/management/journal.rs).
// - Snapshots: `DrasiLib::save_snapshot`, `snapshots`, `snapshot`,
//   `delete_snapshot`, `apply_snapshot` and `export_snapshot`
//   (lib/src/lib_core/api.rs). The export: `DrasiLib::export_definition`
//   (lib/src/management.rs).
// - The plan of an update is what the update loses, as the type of the
//   component answers (`UpdatePlan`, lib/src/management/updates.rs; `Loss`,
//   components/contracts/src/configuration_change.rs; lib/AGENTS.md, "The type
//   says what a change loses"). With nothing lost the object that the
//   component has takes the settings. That is `InPlace` here, and `Restart`
//   when the change also makes the component wait (`UpdatePlan::restarts`).
//   With the object or the data lost the component gets a new object. That is
//   `Recreate` here.
//
// Where DrasiLib differs today. Runs of this model replay on DrasiLib
// (lib/tests/management/unit_replay.rs). Each test that is named here alone in
// brackets is one of them: it shows its difference, and it is ignored until
// DrasiLib does as the model. Read in the code on 2027-01-01:
// - U1: a start of the instance tries a failed creation again only when that
//   failure can pass. Here it tries each one.
// - U1: a stop of the instance comes while a start still waits for another
//   component. Here the start has built the component again whose creation had
//   failed. In DrasiLib the next start does it
//   (`u1_a_stop_during_a_start_leaves_no_failed_creation`).
// - U1, U5: a start of the instance also starts a component that an open change
//   removes (`u5_a_start_leaves_what_the_open_change_removes`).
// - U3: a definition gives a component other settings, and the next one gives it
//   its old settings before its object got the others. Here the object stays. In
//   DrasiLib another object is built, and a component that is Failed starts
//   with it (`u4_a_change_back_leaves_a_failed_component_as_it_is`).
// - U3: a component could not be built, and then the part that it is built with
//   leaves. Here its creation is still failed. In DrasiLib it is Pending, waits
//   for the part, and has no failure any more
//   (`u4_a_failed_creation_stays_when_its_part_leaves`).
// - U4: a component is Failed, and its new object could not be built either. Here
//   a start builds that object again. In DrasiLib it starts with the settings
//   that it has (`u4_a_start_of_a_failed_component_tries_its_settings_again`).
// - U5: an all-or-nothing change gives other settings to a component that waits
//   for a part. Here the change stays open until the part comes. In DrasiLib it
//   ends as applied, and the component gets its object when the part comes
//   (`u5_a_change_of_a_component_without_its_part_stays_open`).
// - U5: DrasiLib asks the type of a component what its update loses, before it
//   accepts a change, and an error of the type refuses the request
//   (`plan_updates`, lib/src/management/runtime/update_planning.rs). Here the
//   object is asked while an all-or-nothing change is prepared, and a "no" puts
//   the change back.
// - U5: DrasiLib refuses three all-or-nothing changes that no rule here refuses:
//   one that gives a name to a component of another kind or with another ID, one
//   that builds a resource again which a component uses, and one that asks for a
//   logged graph in the first definition (`refused_as_all_or_nothing`,
//   lib/src/management/runtime/open_change.rs). Each of them can be a best-effort
//   change.
// - U7: an instance that keeps its configuration takes an object only from a
//   request with the word `ending_persistence`, and its builder takes none
//   (`Basis::ends_the_keeping`, lib/src/management/runtime/basis.rs; shown by
//   `u7_a_keeping_instance_refuses_it_without_the_word` and
//   `u7_the_builder_of_a_keeping_instance_refuses_an_object` in
//   lib/tests/management/supplied.rs). Here any request can bring one.
//
// The environment is the host, the components and the process. The host
// sends definitions, operations, snapshots, starts, stops and a shutdown. A
// build, an update, a start and a removal can fail, a started component can
// fail at any time, and an object can say that it cannot take an update.
// The part that a component is built with can be absent. A process can end
// at any time, and a new process builds a new instance.
//
// Abstracted away:
// - How a change stops components: drain-then-stop or stop, as its request says
//   (`component_state.qnt`, rule P5; `unit_change.qnt`, rule H1). Both ways lead
//   to the same configurations, the same states at rest and the same answers,
//   and nothing of it is stored, so the steps here are the same for both.
// - The steps inside a component's change of state (Creating, Starting,
//   Stopping, Disposing, a pause): `component_state.qnt` and
//   `unit_change.qnt`. In this model a build, a start, a switch and a
//   removal are one step each. So the model does not show that a staged
//   object never holds the data of its component: `unit_change.qnt` does.
// - Connections, the order of the steps by data dependencies, and the
//   components that a change reaches without naming them.
// - The content of a definition and of a journal entry, and the preview: a
//   preview is the plan of this model without the store.
// - The graph's own retries (`component_state.qnt`).
// - A definition that adds a component again while its removal is not
//   complete, and a change of a supplied component other than its removal.
// - A supplied object that is built with the part that can be absent.
// - Secrets, the components of a host's own (`Request::host`,
//   lib/src/management/request.rs) and isolation groups.
// - The two words of a request that ask for a new object, `replace` and
//   `begin_again` (`ChangeRequest`, lib/src/management/request.rs).
// - A shutdown that does not complete (`ShutdownOutcome::completion`,
//   lib/src/lib_core.rs): in this model a shutdown is one step. What a
//   clean-up needs that fails again then is rule P14 of `component_state.qnt`.
// - Two or more instances that keep their configurations in one store.
//
// Enumerations are strings, as in `component_state.qnt`.
//
// The field `broken` of the state is for the checks only: no step reads
// it. It names the rules that the last step broke, and the checks say that
// it names none.
//
// Bounds: N components with VERSIONS settings each, MAX_CHANGES accepted
// definitions, MAX_OPERATIONS operations, MAX_FAULTS failures and
// MAX_INSTANCES instances, fixed by the instances at the end of the file.
// ALLOWED names what the host and the environment do in an instance.

module drasilib_unit {
  // ------------------------------------------------------------------
  // Constants
  // ------------------------------------------------------------------

  // The components are 0 to N - 1. The settings of a component are a number
  // from 1 to VERSIONS, and 0 means that the component is not in the
  // configuration.
  const N: int
  const VERSIONS: int
  // The configuration store keeps the configuration on disk
  // (`ConfigurationStore::is_persistent`).
  const PERSISTENT: bool
  // The definition that the builder gives to the first instance.
  const FIRST: int -> int
  // The components that are to run when the instance starts (`auto_start`).
  const AUTO_START: Set[int]
  // The components that are built with the part that can be absent.
  const USES: Set[int]
  // The components whose object a program can supply.
  const SUPPLIABLE: Set[int]
  // The boundaries that an update can need.
  const KINDS: Set[str]
  // What the host and the environment do: "apply", "allOrNothing", "limit"
  // (the time limit of an open change passes), "withdraw", "refusals",
  // "provide", "operate", "instance", "shutdown", "newInstance", "part",
  // "snapshot".
  const ALLOWED: Set[str]
  const SNAPSHOT_NAMES: Set[str]
  const MAX_CHANGES: int
  const MAX_OPERATIONS: int
  const MAX_FAULTS: int
  const MAX_INSTANCES: int

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  type Config = int -> int

  type InstanceLife = str
  pure val NotRunning: InstanceLife = "NotRunning"
  pure val IsRunning: InstanceLife = "IsRunning"
  pure val ShutDown: InstanceLife = "ShutDown"

  // The states of `component_state.qnt` in which no hook runs, without
  // Blocked: this model has no connections.
  type ComponentState = str
  pure val NotInGraph: ComponentState = "NotInGraph"
  pure val Pending: ComponentState = "Pending"
  pure val CreationFailed: ComponentState = "CreationFailed"
  pure val Stopped: ComponentState = "Stopped"
  pure val Running: ComponentState = "Running"
  pure val Failed: ComponentState = "Failed"

  // What failed (`FailurePhase`). `Update` is a failure of the phase
  // `Creation` on a built component (`ObservedComponent::update_failed`).
  type FailurePhase = str
  pure val NoFailure: FailurePhase = ""
  pure val Creation: FailurePhase = "Creation"
  pure val Activation: FailurePhase = "Activation"
  pure val Processing: FailurePhase = "Processing"
  pure val Update: FailurePhase = "Update"
  pure val Removal: FailurePhase = "Removal"

  type UpdateMode = str
  pure val NoUpdate: UpdateMode = ""
  pure val InPlace: UpdateMode = "InPlace"
  pure val Restart: UpdateMode = "Restart"
  pure val Recreate: UpdateMode = "Recreate"

  type ChangeMode = str
  pure val BestEffort: ChangeMode = "BestEffort"
  pure val AllOrNothing: ChangeMode = "AllOrNothing"

  type Phase = str
  pure val NoChange: Phase = ""
  pure val Preparing: Phase = "Preparing"
  pure val Applying: Phase = "Applying"

  type Outcome = str
  pure val Done: Outcome = "Done"
  pure val Accepted: Outcome = "Accepted"
  pure val Unchanged: Outcome = "Unchanged"
  pure val Repeated: Outcome = "Repeated"
  pure val RefusedFault: Outcome = "RefusedFault"
  pure val RefusedRevision: Outcome = "RefusedRevision"
  pure val RefusedInProgress: Outcome = "RefusedInProgress"
  pure val RefusedRequest: Outcome = "RefusedRequest"
  pure val PutBack: Outcome = "PutBack"
  pure val REFUSALS: Set[Outcome] = Set(RefusedFault, RefusedRevision, RefusedInProgress, RefusedRequest)

  type GraphStatus = str
  pure val Changing: GraphStatus = "Changing"
  pure val Settled: GraphStatus = "Settled"

  // The node of a component.
  type Node = {
    state: ComponentState,
    // The settings of the active object and of the staged object. 0 means
    // that the node does not have the object.
    active: int,
    staged: int,
    // A program supplied the object of this component.
    supplied: bool,
    // The component is to run. An addition and a start of the instance set
    // it from AUTO_START, and a start or a stop operation changes it.
    toRun: bool,
    failure: FailurePhase,
    // The boundary of the accepted update that is not applied yet.
    update: UpdateMode,
    // The object said that it can take its update.
    agreed: bool,
    // The new object could not be built: the active object keeps its old
    // settings.
    stale: bool,
    // The configuration does not have the component: it is to be removed.
    leaving: bool,
  }

  // A journal entry. `reverses` is the revision of the entry that it
  // reverses, or 0.
  type Entry = { revision: int, request: int, mode: ChangeMode, reverses: int }
  type Snapshot = { name: str, config: Config }

  // What the configuration store has on disk. `open` says that the last
  // entry is an all-or-nothing change that is not applied yet, and
  // `previous` is the configuration before it.
  type Stored = {
    revision: int, config: Config, journal: List[Entry], snapshots: Set[Snapshot],
    open: bool, previous: Config,
  }

  // The all-or-nothing change that is open. `notBuilt` is for a put-back, which
  // builds these again: the components of the change whose creation had failed
  // when DrasiLib began to apply it. `data` is a ghost: the components that had
  // data when the change was accepted.
  type Change = { phase: Phase, previous: Config, limit: bool, kind: UpdateMode, notBuilt: Set[int], data: Set[int] }

  // Monitors of the last step.
  type Last = {
    kind: str, outcome: Outcome,
    revision: int, entries: List[Entry], stored: int, snapshots: Set[Snapshot],
    previous: Config, erased: Set[int], builtAgain: Set[int],
  }

  type State = {
    instance: int,
    life: InstanceLife,
    config: Config,
    revision: int,
    journal: List[Entry],
    snapshots: Set[Snapshot],
    nodes: int -> Node,
    change: Change,
    // The instance keeps its configuration in the store, and the revision
    // before the request that ended that.
    keeping: bool,
    keptUntil: int,
    store: Stored,
    // The part that the components of USES are built with is there.
    part: bool,
    // The components that have data on disk.
    disk: Set[int],
    // Ghost: the components that lost their data to a put-back.
    lost: Set[int],
    changes: int,
    operations: int,
    faults: int,
    last: Last,
    // For the checks only: the rules that the last step broke. No action
    // reads it, and it is always empty in this model.
    broken: Set[str],
  }

  var s: State

  // ------------------------------------------------------------------
  // Helpers
  // ------------------------------------------------------------------

  pure val COMPONENTS: Set[int] = 0.to(N - 1)
  pure val NONE: Config = COMPONENTS.mapBy(_ => 0)
  pure val CONFIGS: Set[Config] = COMPONENTS.setOfMaps(0.to(VERSIONS))
  pure val NO_JOURNAL: List[Entry] = List()
  pure val NO_SNAPSHOTS: Set[Snapshot] = Set()
  pure val NO_COMPONENTS: Set[int] = Set()
  pure val SEED: Entry = { revision: 1, request: 0, mode: BestEffort, reverses: 0 }

  pure val NO_NODE: Node = {
    state: NotInGraph, active: 0, staged: 0, supplied: false, toRun: false,
    failure: NoFailure, update: NoUpdate, agreed: false, stale: false, leaving: false,
  }
  pure def added(c: int, supplied: bool): Node =
    { ...NO_NODE, state: Pending, toRun: AUTO_START.contains(c), supplied: supplied }
  pure def freshNodes(config: Config): int -> Node =
    COMPONENTS.mapBy(c => if (config.get(c) != 0) added(c, false) else NO_NODE)

  pure val NO_CHANGE: Change = {
    phase: NoChange, previous: NONE, limit: false, kind: NoUpdate, notBuilt: NO_COMPONENTS, data: NO_COMPONENTS,
  }
  pure val NO_STORE: Stored = {
    revision: 0, config: NONE, journal: NO_JOURNAL, snapshots: NO_SNAPSHOTS, open: false, previous: NONE,
  }
  pure val NO_LAST: Last = {
    kind: "", outcome: Done, revision: 0, entries: NO_JOURNAL, stored: 0, snapshots: NO_SNAPSHOTS,
    previous: NONE, erased: NO_COMPONENTS, builtAgain: NO_COMPONENTS,
  }

  pure def inGraph(x: Node): bool = x.state != NotInGraph

  // The rules that a step broke. These are rules about what one step does,
  // so they compare the state before the step with the state after it. Each
  // has the name of the property that reads it.
  pure def brokenRules(before: State, after: State, kind: str, outcome: Outcome): Set[str] = {
    def old(c) = before.nodes.get(c)
    def new(c) = after.nodes.get(c)
    // The open change names the component.
    def named(c) = before.change.phase != NoChange and before.change.previous.get(c) != before.config.get(c)
    def holds(x, settings) = settings != 0 and (x.active == settings or x.staged == settings)
    Set(
      if (kind == "stop" and COMPONENTS.exists(c => old(c).active != new(c).active or old(c).staged != new(c).staged))
        "aStopKeepsTheObjects" else "",
      // U3: a removal that failed waits for a retry. Until then the component
      // keeps its objects, whatever else happens. A shutdown and a new
      // instance leave no object.
      if (not(Set("shutdown", "newInstance").contains(kind))
          and COMPONENTS.exists(c => old(c).leaving and old(c).failure == Removal and not(and {
            new(c).leaving, new(c).active == old(c).active, new(c).staged == old(c).staged,
            new(c).failure == Removal or (kind == "operation" and new(c).failure == NoFailure),
          })))
        "aFailedRemovalWaitsForARetry" else "",
      // U2, U3: the objects that were built with a part go with it. Only a
      // component whose removal failed keeps its own.
      if (kind == "partLeaves" and USES.exists(c => inGraph(old(c)) and (new(c).active != 0 or new(c).staged != 0)
            and not(old(c).leaving and old(c).failure == Removal)))
        "noObjectOfALostPartStays" else "",
      // U2, U3: the part comes back only when no object is left that was built
      // with it.
      if (kind == "partArrives" and USES.exists(c => inGraph(old(c)) and (old(c).active != 0 or old(c).staged != 0)))
        "noObjectOfALostPartStays" else "",
      if (Set("build", "stage").contains(kind) and not(before.part)
          and USES.exists(c => or {
            not(Set(0, old(c).active).contains(new(c).active)),
            not(Set(0, old(c).staged).contains(new(c).staged)),
            old(c).state != CreationFailed and new(c).state == CreationFailed,
          }))
        "nothingIsBuiltWithoutItsPart" else "",
      if (outcome == Accepted and before.config == after.config)
        "anAcceptedDefinitionChangesSomething" else "",
      // U1: a shutdown carries out each removal that was accepted, and erases
      // the data of no other component.
      if (kind == "shutdown" and COMPONENTS.exists(c =>
            if (inGraph(old(c)) and old(c).leaving and not(named(c))) after.disk.contains(c) or inGraph(new(c))
            else before.disk.contains(c) != after.disk.contains(c)))
        "aShutdownErasesWhatIsRemoved" else "",
      if (before.change.phase == Preparing and Set("update", "switch").contains(kind)
          and COMPONENTS.exists(c => named(c) and old(c) != new(c)))
        "nothingIsAppliedWhilePreparing" else "",
      // U5: while a change is prepared, no object that the graph builds has
      // the settings of the change.
      if (before.change.phase == Preparing and kind == "build"
          and COMPONENTS.exists(c => named(c) and old(c).active != new(c).active
            and new(c).active == before.config.get(c)))
        "nothingIsAppliedWhilePreparing" else "",
      // U5: the acceptance of an all-or-nothing change changes nothing in a
      // component of the graph that has no object.
      if (before.change.phase == NoChange and after.change.phase == Preparing
          and COMPONENTS.exists(c => before.config.get(c) != 0 and after.config.get(c) != 0
            and old(c).active == 0 and old(c) != new(c)))
        "nothingIsAppliedWhilePreparing" else "",
      if (before.change.phase == Applying and outcome != PutBack
          and COMPONENTS.exists(c => named(c) and old(c).active == before.config.get(c)
            and old(c).state != Failed and new(c).state == Failed))
        "aFailureWithTheNewSettingsPutsTheChangeBack" else "",
      if (before.change.phase == Applying and kind == "discard"
          and COMPONENTS.exists(c => named(c) and holds(old(c), before.change.previous.get(c))
            and not(holds(new(c), before.change.previous.get(c)))))
        "theReplacedObjectIsKeptWhileTheChangeIsOpen" else "",
      if (not(Set("shutdown", "newInstance").contains(kind))
          and COMPONENTS.exists(c => old(c).supplied and old(c).state == CreationFailed
            and not(Set(CreationFailed, NotInGraph).contains(new(c).state))))
        "aSuppliedObjectIsNotBuiltAgain" else "",
      // U5: when DrasiLib had begun to apply the change, a put-back leaves no
      // object in a component that could not be built before the change, and no
      // failure: the graph builds it. A new instance builds every component
      // anew.
      if (outcome == PutBack and kind != "newInstance"
          and before.change.notBuilt.exists(c => not(and {
            new(c).state == Pending, new(c).active == 0, new(c).staged == 0, new(c).failure == NoFailure })))
        "aPutBackBuildsAFailedCreationAgain" else "",
      // U5: DrasiLib knows these components when it begins to apply the
      // change, also after it has built them with the settings of the change.
      if (kind == "beginApply"
          and COMPONENTS.exists(c => named(c) and before.config.get(c) != 0
            and (old(c).state == CreationFailed) != after.change.notBuilt.contains(c)))
        "aPutBackBuildsAFailedCreationAgain" else "",
      // U5: a put-back before that changes nothing in such a component, apart
      // from a removal that the change asked for.
      if (outcome == PutBack and kind != "newInstance" and before.change.phase == Preparing
          and COMPONENTS.exists(c => old(c).state == CreationFailed and { ...old(c), leaving: new(c).leaving } != new(c)))
        "aPutBackBeforeTheApplyLeavesAFailedCreation" else "",
    ).exclude(Set(""))
  }

  // The same for DrasiLib's answer to a definition. `fault` and `conflict`
  // say what is wrong with the request.
  pure def judged(fault: bool, conflict: bool, wasOpen: bool, after: State): State = {
    val outcome = after.last.outcome
    { ...after, broken: after.broken.union(Set(
      if (fault and not(Set(RefusedFault, Repeated).contains(outcome)))
        "aDefinitionWithAFaultIsRefused" else "",
      if (conflict and not(Set(RefusedFault, RefusedRevision, Repeated).contains(outcome)))
        "aRequestForALeftRevisionIsRefused" else "",
      if ((outcome == RefusedFault and not(fault)) or (outcome == RefusedRevision and not(conflict))
          or (outcome == RefusedInProgress and not(wasOpen)))
        "aRefusalHasItsCause" else "",
    ).exclude(Set(""))) }
  }

  // The same for DrasiLib's answer to a request for the component `c`: a start,
  // a stop or a retry. The monitor `last` then has the request as its kind.
  pure def judgedRequest(request: str, c: int, before: State, after: State): State = {
    val x = before.nodes.get(c)
    val y = after.nodes.get(c)
    val outcome = after.last.outcome
    val unchanged = after.nodes == before.nodes
    // What the request asks for is so already: the component runs, or is to
    // run as soon as it can; or it is at rest or not built yet, and is not to
    // run.
    val isSo =
      if (request == "startRequest") x.toRun and Set(Pending, Stopped, Running).contains(x.state)
      else request == "stopRequest" and not(x.toRun) and Set(Pending, Stopped).contains(x.state)
    { ...after, last: { ...after.last, kind: request }, broken: after.broken.union(Set(
      if (request == "startRequest" and x.state == CreationFailed and not(outcome == RefusedRequest and unchanged))
        "aStartAfterAFailedCreationIsRefused" else "",
      if (request == "retryRequest" and x.state == CreationFailed and not(x.supplied)
          and not(outcome == Done and y.state == Pending and y.failure == NoFailure))
        "aRetryIsTheWayOutOfAFailedCreation" else "",
      if (isSo and not(outcome == Done and unchanged))
        "aRequestForWhatIsAlreadySoChangesNothing" else "",
    ).exclude(Set(""))) }
  }

  // The state after a step, with the monitors of the step.
  pure def record(before: State, after: State, kind: str, outcome: Outcome): State = { ...after, last: {
    kind: kind, outcome: outcome,
    revision: before.revision, entries: before.journal, stored: before.store.revision,
    snapshots: before.snapshots,
    previous:
      if (kind == "newInstance" and outcome == PutBack) before.store.previous
      else if (outcome == PutBack or kind == "endChange") before.change.previous
      else NONE,
    erased: before.disk.exclude(after.disk),
    builtAgain: if (outcome == PutBack and kind != "newInstance") before.change.notBuilt else NO_COMPONENTS,
  }, broken: brokenRules(before, after, kind, outcome) }

  // U5: the node of a component that the graph is to build, with no object.
  pure def toBuild(x: Node): Node =
    { ...x, state: Pending, active: 0, staged: 0, failure: NoFailure, update: NoUpdate, agreed: false, stale: false }

  pure def spendFault(st: State, ok: bool): State = if (ok) st else { ...st, faults: st.faults + 1 }
  pure def withNode(st: State, c: int, x: Node): State = { ...st, nodes: st.nodes.set(c, x) }

  // What the store has after the instance stored `st`.
  pure def stored(st: State, open: bool, previous: Config): Stored = {
    revision: st.revision, config: st.config, journal: st.journal, snapshots: st.snapshots,
    open: open, previous: previous,
  }

  // The previous configuration is put back: a new revision, and a journal
  // entry that reverses the entry of the change. The plan of each component
  // follows from the configuration that is put back. A component that could
  // not be built before the change is built again when DrasiLib had begun to
  // apply the change: an object that it got with the settings of the change
  // goes, and the graph builds the component from its previous settings. Before
  // that, nothing was done to it, and it stays as it was. (Later no component
  // of the change is CreationFailed: one that cannot be built then puts the
  // change back in the same step.)
  pure def putBack(st: State): State = {
    val back = st.change.previous
    val entry = { revision: st.revision + 1, request: 0, mode: BestEffort, reverses: st.revision }
    val result = { ...st,
      config: back,
      revision: st.revision + 1,
      journal: st.journal.append(entry),
      nodes: COMPONENTS.mapBy(c => {
        val x = st.nodes.get(c)
        val now = st.config.get(c)
        val was = back.get(c)
        if (now == was) x
        else if (was == 0) { ...x, leaving: true }
        else if (now == 0) { ...x, leaving: false }
        else if (x.state == CreationFailed) x
        else if (x.active == 0 or st.change.notBuilt.contains(c)) toBuild(x)
        else { ...x,
          // The object of the previous configuration is still there: the
          // component is switched back to it.
          update:
            if (x.failure == Update or x.staged == was) Recreate
            else if (x.active == was) NoUpdate
            else st.change.kind,
          agreed: false, stale: false }
      }),
      change: NO_CHANGE,
      lost: st.lost.union(COMPONENTS.filter(c =>
        back.get(c) != 0 and st.change.data.contains(c) and not(st.disk.contains(c)))),
    }
    { ...result, store: if (st.keeping) stored(result, false, NONE) else st.store }
  }

  def node(c: int): Node = s.nodes.get(c)
  def cfg(c: int): int = s.config.get(c)
  def open: bool = s.change.phase != NoChange
  // The open change names the component.
  def changedBy(c: int): bool = open and s.change.previous.get(c) != cfg(c)
  def partOk(c: int): bool = not(USES.contains(c)) or s.part
  def wantsRun(c: int): bool = s.life == IsRunning and node(c).toRun

  // ------------------------------------------------------------------
  // The plan: what the graph does by itself
  // ------------------------------------------------------------------

  // The component is in the graph and in the configuration.
  def live(c: int): bool = s.life != ShutDown and inGraph(node(c)) and not(node(c).leaving) and cfg(c) != 0

  // The component needs a new object: it has none, or its update needs one.
  // An object that is Failed does not take an update on itself, and an
  // object that did not take an update is not used again.
  def needsNewObject(c: int): bool = or {
    node(c).active == 0,
    node(c).update != NoUpdate and (node(c).update == Recreate or node(c).state == Failed),
  }

  // The component gets its update on the object that it has.
  def onSameObject(c: int): bool = and {
    node(c).active != 0, node(c).active != cfg(c),
    Set(InPlace, Restart).contains(node(c).update), node(c).state != Failed,
  }

  // An open change applies its components only after it prepared them all.
  def mayApply(c: int): bool = not(changedBy(c)) or s.change.phase == Applying

  // The open change adds the component: it was not in the configuration
  // before.
  def addedByChange(c: int): bool = changedBy(c) and s.change.previous.get(c) == 0

  // The first object of a component. The graph builds it at any time, but
  // not for a component that an open change adds: that one gets its object
  // with the change (U6).
  def canBuild(c: int): bool = and {
    live(c), node(c).state == Pending, node(c).active == 0, node(c).staged == 0,
    not(addedByChange(c)), partOk(c),
  }
  // U5: the settings of the object that the graph builds. While an open
  // change is prepared, they are the settings from before the change.
  def builtWith(c: int): int =
    if (changedBy(c) and s.change.phase == Preparing) s.change.previous.get(c) else cfg(c)

  // A new object beside the active one, and the object of each component
  // that an open change adds.
  def canStage(c: int): bool = and {
    live(c), needsNewObject(c), node(c).active != 0 or addedByChange(c),
    node(c).staged == 0, not(node(c).stale), partOk(c),
    node(c).active == 0 implies node(c).state == Pending,
  }

  def canAsk(c: int): bool = and {
    live(c), changedBy(c), s.change.phase == Preparing, onSameObject(c), not(node(c).agreed),
  }

  def canUpdate(c: int): bool = and {
    live(c), onSameObject(c), mayApply(c), changedBy(c) implies node(c).agreed,
  }

  def canSwitch(c: int): bool = and {
    live(c), node(c).staged != 0, node(c).staged == cfg(c),
    node(c).active != cfg(c) or node(c).update == Recreate, mayApply(c),
  }

  def canStart(c: int): bool = and {
    live(c), s.life == IsRunning, node(c).state == Stopped, node(c).toRun, node(c).active != 0,
  }

  // The staged object is not the one that the configuration asks for, or
  // the active object is. The object that a switch of an open change
  // replaced is kept while the change is open.
  def canDiscard(c: int): bool = and {
    s.life != ShutDown, inGraph(node(c)), not(node(c).leaving), node(c).staged != 0,
    node(c).staged != cfg(c) or (node(c).active == cfg(c) and node(c).update != Recreate),
    not(canStart(c)),
    not(changedBy(c) and node(c).active == cfg(c) and node(c).update == NoUpdate
      and node(c).staged == s.change.previous.get(c)),
  }

  // The removals of an open change are last.
  def canRemove(c: int): bool = and {
    s.life != ShutDown, inGraph(node(c)), node(c).leaving, node(c).failure != Removal,
    not(changedBy(c)),
  }

  def prepared(c: int): bool = or {
    cfg(c) == 0,
    // U5: a component of the running graph that has no object. DrasiLib
    // prepares nothing for it.
    node(c).active == 0 and not(addedByChange(c)),
    needsNewObject(c) and node(c).staged == cfg(c),
    onSameObject(c) and node(c).agreed,
    not(needsNewObject(c)) and not(onSameObject(c)),
  }
  // The change has no step left for the component: it has the settings of
  // the change, and no start is outstanding. A component that was Failed
  // before DrasiLib applied the change stays Failed, in the list of what
  // needs fixing.
  def applied(c: int): bool = or {
    cfg(c) == 0,
    node(c).active == cfg(c) and node(c).update == NoUpdate and not(canStart(c)),
  }

  def canBeginApply: bool = and {
    s.life != ShutDown, s.change.phase == Preparing, COMPONENTS.forall(c => changedBy(c) implies prepared(c)),
  }
  def canEndChange: bool = and {
    s.life != ShutDown, s.change.phase == Applying, COMPONENTS.forall(c => changedBy(c) implies applied(c)),
  }

  // A failure of this component puts the open change back: the component
  // has the settings of the change.
  def failsTheChange(c: int): bool = changedBy(c) and s.change.phase == Applying and node(c).active == cfg(c)

  // ------------------------------------------------------------------
  // What a host reads
  // ------------------------------------------------------------------

  // The graph has a step to take now.
  val busy: bool = or {
    COMPONENTS.exists(c => or {
      canBuild(c), canStage(c), canAsk(c), canUpdate(c), canSwitch(c), canStart(c), canDiscard(c), canRemove(c),
    }),
    canBeginApply,
    canEndChange,
  }
  // The graph has a step of its own to take. An open change is such a
  // step: it has a time limit, and the graph puts it back when the limit
  // passes.
  val changing: bool = busy or (open and s.change.limit)
  val graphStatus: GraphStatus = if (changing) Changing else Settled

  // The component waits for the part that it is built with.
  def waitsForPart(c: int): bool = and {
    live(c), not(partOk(c)), needsNewObject(c), not(node(c).stale), node(c).staged != cfg(c),
    node(c).active == 0 implies node(c).state == Pending,
  }

  type Problem = str
  pure val CreationHasFailed: Problem = "creation failed"
  pure val HasFailed: Problem = "failed"
  pure val UpdateHasFailed: Problem = "update failed"
  pure val CleanUpHasFailed: Problem = "clean-up failed"
  // The component runs, and not with the accepted settings.
  pure val CannotBuildNew: Problem = "new object cannot be built"
  pure val PartAbsent: Problem = "part absent"

  def problemsAt(c: int): Set[Problem] = Set(
    if (node(c).state == CreationFailed) CreationHasFailed else "",
    if (Set(Activation, Processing).contains(node(c).failure)) HasFailed else "",
    if (node(c).failure == Update) UpdateHasFailed else "",
    if (node(c).failure == Removal) CleanUpHasFailed else "",
    if (node(c).stale) CannotBuildNew else "",
    if (waitsForPart(c)) PartAbsent else "",
  ).exclude(Set(""))

  type Cause = { component: int, problem: Problem }
  def needsFixing: Set[Cause] =
    COMPONENTS.map(c => problemsAt(c).map(p => { component: c, problem: p })).flatten()

  // The components that a start of the instance names in its error.
  def failedComponents: Set[int] = COMPONENTS.filter(c => node(c).failure != NoFailure)

  def holdsSupplied: bool = COMPONENTS.exists(c => node(c).supplied)

  // ------------------------------------------------------------------
  // Initial state: the first instance, built from the builder's definition.
  // ------------------------------------------------------------------

  pure val FIRST_STATE: State = {
    instance: 1, life: NotRunning,
    config: FIRST, revision: 1, journal: List(SEED), snapshots: NO_SNAPSHOTS,
    nodes: freshNodes(FIRST), change: NO_CHANGE,
    keeping: PERSISTENT, keptUntil: 0, store: NO_STORE,
    part: true, disk: NO_COMPONENTS, lost: NO_COMPONENTS,
    changes: 0, operations: 0, faults: 0,
    last: { ...NO_LAST, revision: 1, entries: List(SEED), stored: if (PERSISTENT) 1 else 0 },
    broken: Set(),
  }

  action init = s' = { ...FIRST_STATE, store: if (PERSISTENT) stored(FIRST_STATE, false, NONE) else NO_STORE }

  // ------------------------------------------------------------------
  // The host: definitions
  // ------------------------------------------------------------------

  // The state after DrasiLib accepted the configuration `to`.
  pure def accept(st: State, target: Config, mode: ChangeMode, request: int, limit: bool, kind: UpdateMode, provided: Set[int]): State = {
    val keeping = st.keeping and provided == Set()
    val result = { ...st,
      config: target,
      revision: st.revision + 1,
      journal: st.journal.append({ revision: st.revision + 1, request: request, mode: mode, reverses: 0 }),
      nodes: COMPONENTS.mapBy(c => {
        val x = st.nodes.get(c)
        val before = st.config.get(c)
        val after = target.get(c)
        if (before == after) x
        else if (after == 0) { ...x, leaving: true }
        else if (before == 0) added(c, provided.contains(c))
        // U5: the preparation of an all-or-nothing change changes nothing in
        // a component that is not built yet.
        else if (x.active == 0 and mode == AllOrNothing) x
        else if (x.active == 0) { ...x, state: Pending, failure: NoFailure, update: NoUpdate, agreed: false, stale: false }
        else { ...x,
          update: if (x.failure == Update) Recreate else if (x.active == after) NoUpdate else kind,
          agreed: false, stale: false }
      }),
      change:
        if (mode == AllOrNothing)
          { phase: Preparing, previous: st.config, limit: true, kind: kind, notBuilt: NO_COMPONENTS, data: st.disk }
        else st.change,
      keeping: keeping,
      keptUntil: if (st.keeping and not(keeping)) st.revision else st.keptUntil,
      changes: st.changes + 1,
    }
    { ...result, store: if (keeping) stored(result, mode == AllOrNothing, st.config) else st.store }
  }

  // The definitions that the model sends (see "Abstracted away").
  def sendable(target: Config, provided: Set[int]): bool = and {
    COMPONENTS.forall(c => (target.get(c) != 0 and cfg(c) == 0) implies not(inGraph(node(c)))),
    COMPONENTS.forall(c => (node(c).supplied and target.get(c) != 0) implies target.get(c) == cfg(c)),
    provided.subseteq(COMPONENTS.filter(c => cfg(c) == 0 and target.get(c) != 0 and SUPPLIABLE.contains(c))),
  }

  // DrasiLib's answer to a definition. `fault` says that the definition has
  // a fault of its own, and `conflict` that it names a revision that the
  // configuration has left.
  def answer(kind: str, target: Config, mode: ChangeMode, request: int, fault: bool, conflict: bool,
             limit: bool, boundary: UpdateMode, provided: Set[int]): State =
    judged(fault, conflict, open,
    if (s.journal.select(e => e.request == request).length() > 0) record(s, s, kind, Repeated)
    else if (fault) record(s, s, kind, RefusedFault)
    else if (conflict) record(s, s, kind, RefusedRevision)
    else if (open) record(s, s, kind, RefusedInProgress)
    else if (target == s.config and provided == Set()) record(s, s, kind, Unchanged)
    else record(s, accept(s, target, mode, request, limit, boundary, provided), kind, Accepted))

  def mayChange: bool = s.life != ShutDown and s.changes < MAX_CHANGES

  pure val MODES: Set[ChangeMode] = if (ALLOWED.contains("allOrNothing")) Set(BestEffort, AllOrNothing) else Set(BestEffort)
  pure val YES_NO: Set[bool] = Set(true, false)
  pure val REFUSAL_CHOICES: Set[bool] = if (ALLOWED.contains("refusals")) YES_NO else Set(false)
  def requestIds: Set[int] = if (ALLOWED.contains("refusals")) 1.to(MAX_CHANGES) else Set(s.changes + 1)
  pure val PROVIDED: Set[Set[int]] = if (ALLOWED.contains("provide")) SUPPLIABLE.powerset() else Set(NO_COMPONENTS)

  action apply = {
    nondet target = CONFIGS.oneOf()
    nondet mode = MODES.oneOf()
    nondet request = requestIds.oneOf()
    nondet fault = REFUSAL_CHOICES.oneOf()
    nondet conflict = REFUSAL_CHOICES.oneOf()
    nondet boundary = KINDS.oneOf()
    nondet provided = PROVIDED.oneOf()
    all {
      ALLOWED.contains("apply"), mayChange, sendable(target, provided),
      s' = answer("apply", target, mode, request, fault, conflict, mode == AllOrNothing, boundary, provided),
    }
  }

  // ------------------------------------------------------------------
  // The host: snapshots and export
  // ------------------------------------------------------------------

  // The export: the accepted configuration. None while the instance holds a
  // supplied object.
  def canExport: bool = not(holdsSupplied)
  def exported: Config = s.config

  action takeSnapshot = {
    nondet name = SNAPSHOT_NAMES.oneOf()
    all {
      ALLOWED.contains("snapshot"), s.life != ShutDown, s.operations < MAX_OPERATIONS,
      not(s.snapshots.exists(p => p.name == name)),
      s' = if (holdsSupplied) record(s, s, "takeSnapshot", RefusedRequest)
        else {
          val result = { ...s, snapshots: s.snapshots.union(Set({ name: name, config: s.config })), operations: s.operations + 1 }
          record(s, { ...result, store: if (s.keeping) { ...s.store, snapshots: result.snapshots } else s.store }, "takeSnapshot", Done)
        },
    }
  }

  action deleteSnapshot = {
    nondet name = SNAPSHOT_NAMES.oneOf()
    all {
      ALLOWED.contains("snapshot"), s.life != ShutDown, s.operations < MAX_OPERATIONS,
      s.snapshots.exists(p => p.name == name),
      s' = {
        val result = { ...s, snapshots: s.snapshots.filter(p => p.name != name), operations: s.operations + 1 }
        record(s, { ...result, store: if (s.keeping) { ...s.store, snapshots: result.snapshots } else s.store }, "deleteSnapshot", Done)
      },
    }
  }

  // A snapshot is applied: a definition of the whole graph, like any other.
  action applySnapshot = {
    nondet snapshot = s.snapshots.oneOf()
    nondet mode = MODES.oneOf()
    nondet boundary = KINDS.oneOf()
    all {
      ALLOWED.contains("snapshot"), mayChange, sendable(snapshot.config, Set()),
      s' = answer("applySnapshot", snapshot.config, mode, s.changes + 1, false, false, mode == AllOrNothing, boundary, Set()),
    }
  }

  // ------------------------------------------------------------------
  // The host: operations on one component. They are not stored.
  // ------------------------------------------------------------------

  def mayOperate(c: int): bool = and {
    ALLOWED.contains("operate"), s.life != ShutDown, s.operations < MAX_OPERATIONS,
    inGraph(node(c)), not(node(c).leaving),
  }
  pure def spendOperation(st: State): State = { ...st, operations: st.operations + 1 }

  // A start. After a failed creation it is refused: the request there is a
  // retry, which creates again. After a failed update it is refused too: that
  // object is not started again. A start for a component that runs, or that is
  // to run already, is answered and changes nothing.
  action requestStart = {
    nondet c = COMPONENTS.oneOf()
    val x = node(c)
    all {
      mayOperate(c),
      s' = judgedRequest("startRequest", c, s,
        if (x.failure == Update or x.state == CreationFailed)
          record(s, spendOperation(s), "operation", RefusedRequest)
        else if (x.state == Failed)
          record(s, spendOperation(withNode(s, c, { ...x, state: Stopped, failure: NoFailure, toRun: true, stale: false })), "operation", Done)
        else record(s, spendOperation(withNode(s, c, { ...x, toRun: true })), "operation", Done)),
    }
  }

  // A stop. It is not valid after a failed creation. A stop for a component
  // that is at rest or not built yet, and is not to run, is answered and
  // changes nothing.
  action requestStop = {
    nondet c = COMPONENTS.oneOf()
    val x = node(c)
    all {
      mayOperate(c),
      s' = judgedRequest("stopRequest", c, s,
        if (x.state == CreationFailed) record(s, spendOperation(s), "operation", RefusedRequest)
        else if (x.state == Running or (x.state == Failed and x.failure != Update))
          record(s, spendOperation(withNode(s, c, { ...x, state: Stopped, failure: NoFailure, toRun: false, stale: false })), "operation", Done)
        else record(s, spendOperation(withNode(s, c, { ...x, toRun: false })), "operation", Done)),
    }
  }

  // A retry: of a failed creation, of a start, or of a new object that
  // could not be built. A failed update is terminal.
  action requestRetry = {
    nondet c = COMPONENTS.oneOf()
    val x = node(c)
    all {
      mayOperate(c),
      s' = judgedRequest("retryRequest", c, s,
        if (x.state == CreationFailed and not(x.supplied))
          record(s, spendOperation(withNode(s, c, { ...x, state: Pending, failure: NoFailure })), "operation", Done)
        else if (x.state == Failed and x.failure != Update)
          record(s, spendOperation(withNode(s, c, { ...x, state: Stopped, failure: NoFailure, stale: false })), "operation", Done)
        else if (x.stale)
          record(s, spendOperation(withNode(s, c, { ...x, stale: false })), "operation", Done)
        else record(s, spendOperation(s), "operation", RefusedRequest)),
    }
  }

  // A retry of a removal whose clean-up failed.
  action requestRemoveAgain = {
    nondet c = COMPONENTS.oneOf()
    all {
      ALLOWED.contains("operate"), s.life != ShutDown, s.operations < MAX_OPERATIONS,
      node(c).leaving, node(c).failure == Removal,
      s' = record(s, spendOperation(withNode(s, c, { ...node(c), failure: NoFailure })), "operation", Done),
    }
  }

  // ------------------------------------------------------------------
  // The host: the instance
  // ------------------------------------------------------------------

  // A start: each component that is to run by its definition starts, and a
  // failed creation is tried again.
  action start = all {
    s.life == NotRunning,
    s' = record(s, { ...s, life: IsRunning, nodes: COMPONENTS.mapBy(c => {
      val x = node(c)
      if (not(inGraph(x))) x
      else if (x.state == CreationFailed and not(x.supplied) and not(x.leaving))
        { ...x, state: Pending, failure: NoFailure, toRun: AUTO_START.contains(c) }
      else { ...x, toRun: AUTO_START.contains(c) }
    }) }, "start", Done),
  }

  // A stop: every component stops, and the objects are kept.
  action stop = all {
    ALLOWED.contains("instance"), s.life == IsRunning,
    s' = record(s, { ...s, life: NotRunning, nodes: COMPONENTS.mapBy(c =>
      if (node(c).state == Running) { ...node(c), state: Stopped } else node(c)) }, "stop", Done),
  }

  // The nodes of an instance without objects.
  def withoutObjects: int -> Node = COMPONENTS.mapBy(c =>
    if (inGraph(node(c)))
      { ...node(c), state: Pending, active: 0, staged: 0, failure: NoFailure, update: NoUpdate, agreed: false, stale: false }
    else node(c))

  // The component is to leave the graph: its removal was accepted, and no
  // open change holds it back.
  def isRemoved(c: int): bool = inGraph(node(c)) and node(c).leaving and not(changedBy(c))

  // A shutdown: every object is stopped and disposed, and the stores are
  // closed. A component whose removal was accepted is told to erase its data,
  // also when its clean-up has failed before (`component_state` keeps a
  // removal at a shutdown). The data of every other component stays, also of
  // one that an open change was to remove.
  action shutdown = all {
    ALLOWED.contains("shutdown"), s.life != ShutDown,
    s' = {
      val removed = COMPONENTS.filter(c => isRemoved(c))
      record(s, { ...s, life: ShutDown, nodes: COMPONENTS.mapBy(c => if (removed.contains(c)) NO_NODE else withoutObjects.get(c)),
        disk: s.disk.exclude(removed), change: NO_CHANGE }, "shutdown", Done)
    },
  }

  // A new process builds a new instance, after a shutdown or after the
  // process ended at any other time. It starts from the store, or from the
  // builder's definition. An all-or-nothing change that the store has as
  // open is put back. The data of each component that the configuration
  // does not have is erased.
  action newInstance = all {
    ALLOWED.contains("newInstance"), s.instance < MAX_INSTANCES,
    s' = {
      val base = if (PERSISTENT) { ...s,
          config: s.store.config, revision: s.store.revision, journal: s.store.journal, snapshots: s.store.snapshots,
          change: { ...NO_CHANGE, previous: s.store.previous },
        } else { ...s, config: FIRST, revision: 1, journal: List(SEED), snapshots: NO_SNAPSHOTS, change: NO_CHANGE }
      val undo = PERSISTENT and s.store.open
      val from = { ...base, keeping: PERSISTENT, keptUntil: 0, nodes: COMPONENTS.mapBy(_ => NO_NODE) }
      val built = if (undo) putBack(from) else { ...from, change: NO_CHANGE }
      record(s, { ...built,
        instance: s.instance + 1, life: NotRunning,
        nodes: freshNodes(built.config),
        disk: s.disk.filter(c => built.config.get(c) != 0),
        lost: s.lost,
      }, "newInstance", if (undo) PutBack else Done)
    },
  }

  // ------------------------------------------------------------------
  // The graph: its own steps
  // ------------------------------------------------------------------

  def mayFail(ok: bool): bool = ok or s.faults < MAX_FAULTS

  // The first object of a component is built and initialized. U5: an
  // object that is built while a change is prepared has the settings from
  // before the change, and then has its update to take. An object that
  // cannot be built with the settings of an open change puts the change
  // back.
  action build = {
    nondet c = COMPONENTS.oneOf()
    nondet ok = YES_NO.oneOf()
    all {
      canBuild(c), mayFail(ok),
      s' = if (not(ok) and changedBy(c) and s.change.phase == Applying)
          record(s, putBack(spendFault(s, false)), "build", PutBack)
        else record(s, spendFault(withNode(s, c,
          if (ok) { ...node(c), state: Stopped, active: builtWith(c), failure: NoFailure,
                    update: if (builtWith(c) == cfg(c)) NoUpdate else s.change.kind, agreed: false, stale: false }
          else { ...node(c), state: CreationFailed, failure: Creation }), ok), "build", Done),
    }
  }

  // A new object is built as the staged object. When it cannot be built, an
  // open change is put back, and a best-effort change leaves the active
  // object as it is.
  action stage = {
    nondet c = COMPONENTS.oneOf()
    nondet ok = YES_NO.oneOf()
    all {
      canStage(c), mayFail(ok),
      s' = if (ok) record(s, withNode(s, c, { ...node(c), staged: cfg(c) }), "stage", Done)
        else if (changedBy(c)) record(s, putBack(spendFault(s, false)), "stage", PutBack)
        else record(s, spendFault(withNode(s, c, { ...node(c), stale: true }), false), "stage", Done),
    }
  }

  // DrasiLib asks an object if it can take its update.
  action ask = {
    nondet c = COMPONENTS.oneOf()
    nondet ok = YES_NO.oneOf()
    all {
      canAsk(c), mayFail(ok),
      s' = if (ok) record(s, withNode(s, c, { ...node(c), agreed: true }), "ask", Done)
        else record(s, putBack(spendFault(s, false)), "ask", PutBack),
    }
  }

  // U5: from here a component of the change that has no object is built
  // with the settings of the change, as after any definition. DrasiLib notes
  // which of them could not be built before: a put-back builds them again.
  action beginApply = all {
    canBeginApply,
    s' = record(s, { ...s,
      nodes: COMPONENTS.mapBy(c =>
        if (changedBy(c) and cfg(c) != 0 and not(addedByChange(c)) and node(c).active == 0)
          { ...node(c), state: Pending, failure: NoFailure, update: NoUpdate, agreed: false, stale: false }
        else node(c)),
      change: { ...s.change, phase: Applying,
        notBuilt: COMPONENTS.filter(c => changedBy(c) and cfg(c) != 0 and node(c).state == CreationFailed) } },
      "beginApply", Done),
  }

  // An update on the object that the component has. A component at rest whose
  // object fails it goes to Failed directly (`component_state`, `TRANSITIONS`).
  action update = {
    nondet c = COMPONENTS.oneOf()
    nondet ok = YES_NO.oneOf()
    all {
      canUpdate(c), mayFail(ok),
      s' = if (ok) record(s, withNode(s, c, { ...node(c), active: cfg(c), update: NoUpdate, agreed: false, stale: false }), "update", Done)
        else if (changedBy(c)) record(s, putBack(spendFault(s, false)), "update", PutBack)
        else record(s, spendFault(withNode(s, c,
          { ...node(c), state: Failed, failure: Update, update: NoUpdate, agreed: false }), false), "update", Done),
    }
  }

  // The switch: the active object is stopped, the staged object becomes the
  // active one, and the other object waits in the staged place until the
  // switch is done.
  action switch = {
    nondet c = COMPONENTS.oneOf()
    all {
      canSwitch(c),
      s' = record(s, withNode(s, c, { ...node(c),
        state: Stopped, active: node(c).staged, staged: node(c).active,
        failure: NoFailure, update: NoUpdate, agreed: false, stale: false,
      }), "switch", Done),
    }
  }

  action startComponent = {
    nondet c = COMPONENTS.oneOf()
    nondet ok = YES_NO.oneOf()
    all {
      canStart(c), mayFail(ok),
      s' = if (ok) record(s, { ...withNode(s, c, { ...node(c), state: Running }), disk: s.disk.union(Set(c)) }, "startComponent", Done)
        else {
          val failed = spendFault(withNode(s, c, { ...node(c), state: Failed, failure: Activation }), false)
          if (failsTheChange(c)) record(s, putBack(failed), "startComponent", PutBack)
          else record(s, failed, "startComponent", Done)
        },
    }
  }

  // A started component fails. One whose removal failed has its `stop` or its
  // `dispose` behind it (`component_state`), so it does not fail any more.
  action fails = {
    nondet c = COMPONENTS.oneOf()
    all {
      s.life != ShutDown, node(c).state == Running, node(c).failure != Removal, s.faults < MAX_FAULTS,
      s' = {
        val failed = spendFault(withNode(s, c, { ...node(c), state: Failed, failure: Processing }), false)
        if (failsTheChange(c)) record(s, putBack(failed), "fails", PutBack)
        else record(s, failed, "fails", Done)
      },
    }
  }

  action discard = {
    nondet c = COMPONENTS.oneOf()
    all {
      canDiscard(c),
      s' = record(s, withNode(s, c, { ...node(c), staged: 0 }), "discard", Done),
    }
  }

  // A removal: the component is stopped, disposed and erased.
  action remove = {
    nondet c = COMPONENTS.oneOf()
    nondet ok = YES_NO.oneOf()
    all {
      canRemove(c), mayFail(ok),
      s' = if (ok) record(s, { ...withNode(s, c, NO_NODE), disk: s.disk.exclude(Set(c)) }, "remove", Done)
        else record(s, spendFault(withNode(s, c, { ...node(c), failure: Removal }), false), "remove", Done),
    }
  }

  // The open change is applied. The removals follow, and the change is not
  // put back any more.
  action endChange = all {
    canEndChange,
    s' = record(s, { ...s, change: NO_CHANGE, store: if (s.keeping) { ...s.store, open: false, previous: NONE } else s.store },
      "endChange", Done),
  }

  // The time limit of the open change passes.
  action timeLimit = all {
    ALLOWED.contains("limit"), s.life != ShutDown, open, s.change.limit,
    s' = record(s, putBack(s), "timeLimit", PutBack),
  }

  // The host withdraws the open change: the previous configuration goes
  // back.
  action withdraw = all {
    ALLOWED.contains("withdraw"), s.life != ShutDown, open,
    s' = record(s, putBack(s), "withdraw", PutBack),
  }

  // ------------------------------------------------------------------
  // The environment: the part that components are built with
  // ------------------------------------------------------------------

  // The part goes away. Each object that was built with it is disposed, also
  // the object of a component that an open change removes: when that change
  // is put back, the component waits for the part. A component whose removal
  // failed keeps its object: only a retry ends that (`component_state`, rule
  // P8).
  action partLeaves = all {
    ALLOWED.contains("part"), s.life != ShutDown, s.part,
    s' = record(s, { ...s, part: false, nodes: COMPONENTS.mapBy(c => {
      val x = node(c)
      if (USES.contains(c) and inGraph(x) and (x.active != 0 or x.staged != 0) and x.failure != Removal)
        { ...x, state: if (x.active != 0) Pending else x.state, active: 0, staged: 0,
          failure: if (x.active != 0) NoFailure else x.failure, update: NoUpdate, agreed: false, stale: false }
      else x
    }) }, "partLeaves", Done),
  }

  // The part comes back only when no object that was built with it is left
  // (`component_state`, rule P6). So it does not come while a component whose
  // removal failed still holds it.
  def partIsHeld: bool = USES.exists(c => inGraph(node(c)) and (node(c).active != 0 or node(c).staged != 0))
  action partArrives = all {
    ALLOWED.contains("part"), s.life != ShutDown, not(s.part), not(partIsHeld),
    s' = record(s, { ...s, part: true }, "partArrives", Done),
  }

  action step = any {
    apply, withdraw, takeSnapshot, deleteSnapshot, applySnapshot,
    requestStart, requestStop, requestRetry, requestRemoveAgain,
    start, stop, shutdown, newInstance,
    build, stage, ask, beginApply, update, switch, startComponent, fails, discard, remove, endChange, timeLimit,
    partLeaves, partArrives,
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  // U1: a component runs only in an instance that is running.
  val runsOnlyInARunningInstance = COMPONENTS.forall(c => node(c).state == Running implies s.life == IsRunning)

  // U1: a shut-down instance has no object.
  val shutDownHasNoObject = s.life == ShutDown implies
    COMPONENTS.forall(c => node(c).active == 0 and node(c).staged == 0)

  // U1: a new instance starts from the store, or from the builder's
  // definition. It is not running, and it has no object.
  val newInstanceStartsFromItsConfiguration = s.last.kind == "newInstance" implies and {
    s.life == NotRunning,
    COMPONENTS.forall(c => node(c) == (if (cfg(c) != 0) added(c, false) else NO_NODE)),
    PERSISTENT implies and {
      s.keeping, s.store.config == s.config,
      s.revision == s.last.stored + (if (s.last.outcome == PutBack) 1 else 0),
    },
    not(PERSISTENT) implies (s.config == FIRST and s.revision == 1),
  }

  // U1: a component that waits has no failure, so a start of the instance
  // does not name it in its error.
  val aWaitIsNotAFailure = COMPONENTS.forall(c =>
    (node(c).state == Pending and not(node(c).leaving)) implies not(failedComponents.contains(c)))

  // U2: only an accepted definition, a put-back and a new instance change
  // the revision. A refusal, a repeated request, a definition that changes
  // nothing, an operation and a step of the graph do not.
  val onlyAChangeGetsARevision = s.revision != s.last.revision implies
    (Set(Accepted, PutBack).contains(s.last.outcome) or s.last.kind == "newInstance")

  // The kinds of a step that is a request for one component.
  pure val OPERATIONS: Set[str] = Set("operation", "startRequest", "stopRequest", "retryRequest")

  // U2: a refusal, a repeated request and an operation store nothing.
  val refusalsAndOperationsStoreNothing =
    (REFUSALS.union(Set(Repeated, Unchanged)).contains(s.last.outcome) or OPERATIONS.contains(s.last.kind)) implies and {
      s.journal == s.last.entries, s.store.revision == s.last.stored, s.snapshots == s.last.snapshots,
    }

  // U2: an accepted definition is stored in one step: one revision and one
  // journal entry, and the store has them while the instance keeps its
  // configuration.
  val acceptedIsStoredInOneStep = s.last.outcome == Accepted implies and {
    s.revision == s.last.revision + 1,
    s.journal.length() == s.last.entries.length() + 1,
    s.keeping implies (s.store.revision == s.revision and s.store.config == s.config),
  }

  // U2: the journal has one entry for each revision.
  val journalMatchesTheRevisions = and {
    s.journal.length() == s.revision,
    s.journal.indices().forall(i => s.journal[i].revision == i + 1),
  }

  pure def isPrefix(a: List[Entry], b: List[Entry]): bool =
    a.length() <= b.length() and a.indices().forall(i => a[i] == b[i])

  // U2: journal entries do not change, in the instance and in the store.
  val journalEntriesDoNotChange = and {
    s.last.kind != "newInstance" implies isPrefix(s.last.entries, s.journal),
    PERSISTENT implies isPrefix(s.store.journal, s.journal),
  }

  // U2: a request is accepted one time.
  val aRequestIsAcceptedOnce = s.journal.indices().forall(i => s.journal.indices().forall(j =>
    (i != j and s.journal[i].request != 0) implies s.journal[i].request != s.journal[j].request))

  // U3: when the graph is Settled and nothing needs fixing, the graph is as
  // the accepted configuration says: each component of it has its settings
  // on one object and runs if it is to run, and the graph has no other
  // component.
  val nothingToFixMeansAsAccepted =
    (graphStatus == Settled and needsFixing == Set() and s.life != ShutDown) implies COMPONENTS.forall(c => and {
      inGraph(node(c)) == (cfg(c) != 0),
      cfg(c) != 0 implies and {
        node(c).active == cfg(c), node(c).staged == 0,
        node(c).state == (if (wantsRun(c)) Running else Stopped),
      },
    })

  // The component is not as the accepted configuration says.
  def gap(c: int): bool = or {
    inGraph(node(c)) and cfg(c) == 0,
    cfg(c) != 0 and node(c).active != cfg(c),
    cfg(c) != 0 and wantsRun(c) and node(c).state != Running,
  }

  // U3: when the graph is Settled, the list of what needs fixing has each
  // component that is not as the configuration says. The graph is not
  // Settled while a change is open.
  val everyGapIsInTheList = (graphStatus == Settled and s.life != ShutDown) implies COMPONENTS.forall(c =>
    gap(c) implies problemsAt(c) != Set())

  // U4: a failed update is an error of the component: it is Failed, it is
  // in the list, and the graph does not start that object.
  val failedUpdateIsAnError = COMPONENTS.forall(c => node(c).failure == Update implies and {
    node(c).state == Failed, problemsAt(c).contains(UpdateHasFailed), not(canStart(c)),
  })

  // U5: only an all-or-nothing change is put back, by the entry after it.
  val onlyAllOrNothingIsPutBack = s.journal.indices().forall(i =>
    s.journal[i].reverses != 0 implies and {
      s.journal[i].reverses == s.journal[i].revision - 1,
      s.journal[s.journal[i].reverses - 1].mode == AllOrNothing,
      s.journal[s.journal[i].reverses - 1].reverses == 0,
    })

  // U5: a put-back restores the configuration before the change, as a new
  // revision, and closes the change.
  val putBackRestoresTheConfiguration = s.last.outcome == PutBack implies and {
    s.config == s.last.previous,
    s.journal[s.revision - 1].reverses == s.revision - 1,
    not(open),
    s.keeping implies (s.store.config == s.config and not(s.store.open)),
  }

  // U5: a put-back erases the data of no component of the configuration
  // that it restores.
  val putBackErasesNoData = s.lost == Set()

  // U5: no other definition is accepted while a change is open.
  val openChangeIsTheLastEntry = open implies and {
    s.journal[s.revision - 1].mode == AllOrNothing, s.journal[s.revision - 1].reverses == 0,
  }

  // U5: when a change ends without a put-back, it is applied whole: each
  // component that it names has its settings, and runs if it is to run. A
  // component that was Failed before DrasiLib applied the change is Failed.
  val anAppliedChangeIsWhole = s.last.kind == "endChange" implies COMPONENTS.forall(c =>
    (s.last.previous.get(c) != cfg(c) and cfg(c) != 0) implies and {
      node(c).active == cfg(c), not(wantsRun(c)) or Set(Running, Failed).contains(node(c).state),
    })

  // U5: an open change that has no step to take now waits for a part.
  val anOpenChangeWaitsOnlyForAPart = (open and not(busy) and s.life != ShutDown) implies
    COMPONENTS.exists(c => changedBy(c) and waitsForPart(c))

  // U5: an open change that waits has an end: every all-or-nothing change
  // has a time limit, so the status is Changing while a change is open.
  val anOpenChangeDoesNotWaitWithoutEnd = not(open and graphStatus == Settled and s.life != ShutDown)
  val everyOpenChangeHasATimeLimit = open implies s.change.limit

  // U6: the state of a component is the state of its active object. A
  // staged object alone does not make the component built.
  val stateIsOfTheActiveObject = COMPONENTS.forall(c => and {
    (node(c).active == 0) == Set(NotInGraph, Pending, CreationFailed).contains(node(c).state),
    not(inGraph(node(c))) implies node(c).staged == 0,
  })

  // U6: when a new object cannot be built, the active object keeps its old
  // settings and the component is in the list.
  val oldObjectStaysWhenNewCannotBeBuilt = COMPONENTS.forall(c => node(c).stale implies and {
    node(c).active != 0, node(c).active != cfg(c) or node(c).failure == Update,
    problemsAt(c).contains(CannotBuildNew),
  })

  // U7: an instance keeps its configuration from its build to the first
  // supplied object, and not after that.
  val keepingEndsAtTheFirstSuppliedObject = and {
    s.keeping == (PERSISTENT and s.keptUntil == 0),
    s.keeping implies not(holdsSupplied),
  }

  // U7: while the instance keeps its configuration, the store has it.
  val storeHasTheConfigurationWhileKeeping = s.keeping implies and {
    s.store.revision == s.revision, s.store.config == s.config,
    s.store.journal == s.journal, s.store.snapshots == s.snapshots,
    s.life != ShutDown implies s.store.open == open,
  }

  // U7: after the first supplied object, the store keeps the revision
  // before it.
  val storeKeepsThePointBefore = (PERSISTENT and not(s.keeping)) implies and {
    s.store.revision == s.keptUntil, s.store.revision < s.revision,
  }

  // U7: only a component of the graph has data.
  val dataOnlyOfComponents = s.disk.forall(c => inGraph(node(c)))

  // U8: a snapshot does not change.
  val snapshotsDoNotChange = s.last.kind != "newInstance" implies
    s.snapshots.forall(p => s.last.snapshots.forall(q => q.name == p.name implies q == p))

  // U8: the export of an instance that keeps its configuration is what the
  // store builds a new instance from.
  val exportIsTheStoredConfiguration = (s.keeping and canExport) implies exported == s.store.config

  // [U1] A stop of the instance stops the components and keeps their objects.
  // No object is disposed.
  val aStopKeepsTheObjects = not(s.broken.contains("aStopKeepsTheObjects"))

  // [U1, U3] A shutdown carries out each removal that was accepted, also one
  // that has failed before: the data of the component is erased. It erases the
  // data of no other component. A removal that an open change holds back was
  // not carried out, so the data of that component stays too.
  val aShutdownErasesWhatIsRemoved = not(s.broken.contains("aShutdownErasesWhatIsRemoved"))

  // [U1] A start of the instance starts each component that is to run by its
  // definition, also one that an operation stopped before.
  val aStartStartsWhatIsToRun = s.last.kind == "start" implies COMPONENTS.forall(c =>
    (cfg(c) != 0 and AUTO_START.contains(c)) implies node(c).toRun)

  // [U2] A definition with a fault of its own is refused. Only a request that
  // was accepted before gets another answer: it is a repeated request.
  val aDefinitionWithAFaultIsRefused = not(s.broken.contains("aDefinitionWithAFaultIsRefused"))

  // [U2] A request for a revision that the configuration has left is refused.
  val aRequestForALeftRevisionIsRefused = not(s.broken.contains("aRequestForALeftRevisionIsRefused"))

  // [U2] A definition is refused only for a fault of its own, for its revision or
  // for a change that is open. It is not refused because a part is absent.
  val aRefusalHasItsCause = not(s.broken.contains("aRefusalHasItsCause"))

  // [U2] A component whose part is absent waits. No object is built for it, also
  // not a staged one.
  val nothingIsBuiltWithoutItsPart = not(s.broken.contains("nothingIsBuiltWithoutItsPart"))

  // [U2, U3] When a part goes away, each object that was built with it is
  // disposed, and the component waits. Only a component whose removal failed
  // keeps its object, until a retry. So while the part is absent, no
  // component that is built with it and is not removed has an object. The part
  // comes back only when that last object is gone too.
  val noObjectOfALostPartStays = not(s.broken.contains("noObjectOfALostPartStays")) and
    (not(s.part) implies COMPONENTS.forall(c => (USES.contains(c) and inGraph(node(c)) and not(node(c).leaving))
      implies (node(c).active == 0 and node(c).staged == 0)))

  // [U2] A definition that changes nothing is not accepted as a change.
  val anAcceptedDefinitionChangesSomething = not(s.broken.contains("anAcceptedDefinitionChangesSomething"))

  // [U2] After a failed creation a start request for the component is refused,
  // and it changes nothing.
  val aStartAfterAFailedCreationIsRefused = not(s.broken.contains("aStartAfterAFailedCreationIsRefused"))

  // [U2] After a failed creation the request is a retry: it is accepted, and the
  // graph then builds the component again. (DrasiLib cannot build a supplied
  // object again: U7.)
  val aRetryIsTheWayOutOfAFailedCreation = not(s.broken.contains("aRetryIsTheWayOutOfAFailedCreation"))

  // [U2] A request that asks for what is already so is answered with success,
  // and it changes nothing: a start for a component that is to run and did not
  // fail, and a stop for one that is at rest or not built yet and is not to
  // run.
  val aRequestForWhatIsAlreadySoChangesNothing = not(s.broken.contains("aRequestForWhatIsAlreadySoChangesNothing"))

  // [U3] A component whose removal failed stays until a retry, with its object.
  // No other request and no step of the graph ends that, and the part that it
  // was built with can go away.
  val aFailedRemovalWaitsForARetry = not(s.broken.contains("aFailedRemovalWaitsForARetry"))

  // [U4] An object that did not take its update is not used again. When a later
  // definition asks for the settings that this object has, the component is
  // still built anew.
  val aLaterDefinitionReplacesTheFailedObject = COMPONENTS.forall(c =>
    (node(c).failure == Update and cfg(c) != 0 and node(c).active == cfg(c)) implies node(c).update == Recreate)

  // [U5] DrasiLib prepares the whole bundle before it applies any of it. While it
  // prepares, no component of the change is updated or switched.
  val nothingIsAppliedWhilePreparing = not(s.broken.contains("nothingIsAppliedWhilePreparing"))

  // [U5] A component that has the settings of the open change and then fails puts
  // the change back. One that was Failed before does not.
  val aFailureWithTheNewSettingsPutsTheChangeBack = not(s.broken.contains("aFailureWithTheNewSettingsPutsTheChangeBack"))

  // [U5] When DrasiLib had begun to apply the change, a put-back builds each
  // component again that could not be built before the change. An object that
  // it got with the settings of the change goes first, so such a component
  // never keeps the settings of a change that was put back.
  val aPutBackBuildsAFailedCreationAgain = not(s.broken.contains("aPutBackBuildsAFailedCreationAgain"))

  // [U5] A put-back before DrasiLib began to apply the change leaves such a
  // component as it was: its creation is failed, and a retry is the way out.
  val aPutBackBeforeTheApplyLeavesAFailedCreation = not(s.broken.contains("aPutBackBeforeTheApplyLeavesAFailedCreation"))

  // [U6] The object of the previous configuration is kept until the open change
  // is applied, so that a put-back is a switch back.
  val theReplacedObjectIsKeptWhileTheChangeIsOpen = not(s.broken.contains("theReplacedObjectIsKeptWhileTheChangeIsOpen"))

  // [U7] Data on disk is erased only for a component that the configuration does
  // not have. A new instance keeps the data of the components that it has.
  val onlyARemovedComponentLosesItsData = s.last.erased.forall(c => cfg(c) == 0)

  // [U7] DrasiLib cannot build a supplied object again. After its creation failed
  // the component stays so until it is removed or the instance ends.
  val aSuppliedObjectIsNotBuiltAgain = not(s.broken.contains("aSuppliedObjectIsNotBuiltAgain"))

  // [U8] An instance that holds a supplied object takes no snapshot.
  val noSnapshotWithASuppliedObject = (s.last.kind == "takeSnapshot" and s.last.outcome == Done) implies not(holdsSupplied)

  // ------------------------------------------------------------------
  // Things finish
  // ------------------------------------------------------------------

  // Each check here is about a whole run, and not about one state. It holds
  // for every run in which no step that DrasiLib or the graph can take by
  // itself stays untaken for ever, and in which the time limit of an open
  // change passes. A request of the host, a failure of a component and a
  // part that leaves or arrives are not such steps, so a run in which
  // nothing more comes from outside counts.
  // There is one condition for each step. With one condition for all of
  // them together, a host that stops and starts the instance for ever could
  // keep one step, such as a removal, waiting for ever.
  temporal ownStepsAreTaken = and {
    weakFair(endChange, s), weakFair(remove, s), weakFair(discard, s), weakFair(startComponent, s),
    weakFair(switch, s), weakFair(update, s), weakFair(beginApply, s), weakFair(ask, s), weakFair(stage, s),
    weakFair(build, s),
  }
  // The time limit of an open change passes at some time.
  temporal theLimitPasses = weakFair(timeLimit, s)

  // [U5] Every open change ends. DrasiLib applies an all-or-nothing change
  // whole or puts it back: at the latest when its time limit passes.
  temporal everyChangeEnds = (ownStepsAreTaken and theLimitPasses) implies always(open implies eventually(not(open)))

  // Witness: without its time limit an open change can stay open. The part
  // that a component is built with leaves again each time that it arrived,
  // so the change is never prepared (U5: a wait is not a failure).
  temporal everyChangeEndsWithoutItsLimit = ownStepsAreTaken implies always(open implies eventually(not(open)))

  // The outside comes to rest: from some time on the host neither starts
  // nor stops the instance, and the part neither leaves nor arrives. Every
  // other step from outside has a bound in each instance. Without this, a
  // host that stops and starts the instance for ever, each time before
  // DrasiLib disposes an object that it kept, keeps the status at Changing.
  temporal theOutsideRests = and {
    eventually(always(s.life == IsRunning)) or eventually(always(s.life != IsRunning)),
    eventually(always(s.part)) or eventually(always(not(s.part))),
  }

  // [U3] The instance settles. Whatever the host asked for, the status
  // comes to Settled again when the outside has come to rest.
  temporal theInstanceSettles =
    (ownStepsAreTaken and theLimitPasses and theOutsideRests) implies always(eventually(graphStatus == Settled))

  // Witness: the same without the steps that are taken by themselves.
  temporal theInstanceSettlesWithNoStepTaken = always(eventually(graphStatus == Settled))

  // ------------------------------------------------------------------
  // Witnesses
  // ------------------------------------------------------------------

  def lastEntry: Entry = s.journal[s.revision - 1]

  // The instance runs, the graph is Settled, and every component runs with
  // the accepted settings.
  val witnessNoGraphAsAccepted = not(graphStatus == Settled and s.life == IsRunning and s.revision > 1
    and COMPONENTS.forall(c => node(c).state == Running and node(c).active == cfg(c)))
  val witnessNoRefusedFault = not(s.last.outcome == RefusedFault)
  val witnessNoRefusedRevision = not(s.last.outcome == RefusedRevision)
  val witnessNoRepeatedRequest = not(s.last.outcome == Repeated)
  val witnessNoUnchangedDefinition = not(s.last.outcome == Unchanged)
  val witnessNoRefusedWhileOpen = not(s.last.outcome == RefusedInProgress)
  // A definition is accepted while its part is absent, and the component
  // waits.
  val witnessNoAcceptedAndWaits = not(graphStatus == Settled and not(open) and s.revision > 1
    and COMPONENTS.exists(c => node(c).state == Pending and waitsForPart(c)))
  // A start of the instance leaves one component failed, and another runs.
  val witnessNoStartLeavesAFailure = not(graphStatus == Settled and s.life == IsRunning
    and COMPONENTS.exists(c => node(c).failure == Activation) and COMPONENTS.exists(c => node(c).state == Running))
  // A stop of the instance keeps the objects.
  val witnessNoStopKeepsTheObjects = not(s.last.kind == "stop"
    and COMPONENTS.exists(c => node(c).state == Stopped and node(c).active != 0))
  // A definition is carried out while the instance is stopped.
  val witnessNoChangeWhileStopped = not(graphStatus == Settled and s.life == NotRunning and s.revision > 1
    and COMPONENTS.forall(c => node(c).state == Stopped and node(c).active == cfg(c)))
  val witnessNoShutDown = not(s.life == ShutDown and COMPONENTS.exists(c => inGraph(node(c))))
  // An update failed, and another component runs.
  val witnessNoFailedUpdate = not(COMPONENTS.exists(c => node(c).failure == Update)
    and COMPONENTS.exists(c => node(c).state == Running))
  val witnessNoStartRefusedAfterFailedUpdate = not(s.last.kind == "startRequest" and s.last.outcome == RefusedRequest
    and COMPONENTS.exists(c => node(c).failure == Update))
  // A start request after a failed creation is refused. (No update failed, so
  // it is not refused for that.)
  val witnessNoStartRefusedAfterFailedCreation = not(s.last.kind == "startRequest" and s.last.outcome == RefusedRequest
    and COMPONENTS.exists(c => node(c).state == CreationFailed) and COMPONENTS.forall(c => node(c).failure != Update))
  // A retry after a failed creation is accepted, and the component is to be
  // built again. (After a retry of anything else a component has an object.)
  val witnessNoRetryAfterFailedCreation = not(s.last.kind == "retryRequest" and s.last.outcome == Done
    and COMPONENTS.forall(c => node(c).state == Pending))
  // A start request for a component that runs is answered, and nothing
  // changed. (A start request that changes something leaves a component to run
  // that was not, or leaves none of those that it is for Running.)
  val witnessNoStartOfARunningComponent = not(s.last.kind == "startRequest" and s.last.outcome == Done
    and COMPONENTS.exists(c => node(c).state == Running)
    and COMPONENTS.forall(c => node(c).toRun == AUTO_START.contains(c)))
  // A stop request for a component that is stopped and is not to run is
  // answered, and nothing changed. (It is the first request, and each
  // component is still to run as its definition says.)
  val witnessNoStopOfAStoppedComponent = not(s.last.kind == "stopRequest" and s.last.outcome == Done and s.operations == 1
    and COMPONENTS.exists(c => node(c).state == Stopped and not(AUTO_START.contains(c)))
    and COMPONENTS.forall(c => node(c).toRun == AUTO_START.contains(c)))
  // A later definition builds a component anew after its update failed.
  val witnessNoRebuiltAfterFailedUpdate =
    not(COMPONENTS.exists(c => node(c).failure == Update and node(c).staged != 0 and node(c).staged == cfg(c)
      and node(c).active == cfg(c)))
  // A new object could not be built, and the component runs with its old
  // settings.
  val witnessNoOldSettingsKept = not(graphStatus == Settled
    and COMPONENTS.exists(c => node(c).stale and node(c).state == Running and node(c).active != cfg(c)))
  // After a switch the old object waits in the staged place.
  val witnessNoSwitch = not(s.last.kind == "switch"
    and COMPONENTS.exists(c => node(c).active == cfg(c) and node(c).staged != 0 and node(c).staged != cfg(c)))
  // The old object is disposed when the new one runs.
  val witnessNoOldObjectDisposed = not(s.last.kind == "discard"
    and COMPONENTS.exists(c => node(c).state == Running and node(c).active == cfg(c) and s.revision > 1))
  // In a best-effort change the new object fails to start, and the
  // component is Failed.
  val witnessNoNewObjectFailsToStart = not(s.last.kind == "startComponent" and s.last.outcome == Done
    and COMPONENTS.exists(c => node(c).failure == Activation and node(c).staged != 0))
  val witnessNoRemovalFailed = not(COMPONENTS.exists(c => node(c).leaving and node(c).failure == Removal))
  // The removal of a component failed, and the part that it was built with
  // has gone away since. The component still has its object, and the list of
  // what needs fixing names its clean-up.
  val witnessNoFailedRemovalWithoutItsPart = not(not(s.part) and USES.exists(c =>
    node(c).leaving and node(c).active != 0 and problemsAt(c) == Set(CleanUpHasFailed)))
  // The same component leaves after a retry, while the part is away.
  val witnessNoRetriedRemovalWithoutItsPart = not(and {
    not(s.part), s.last.kind == "remove", s.operations == 1, s.faults == 1, USES.exists(c => not(inGraph(node(c)))) })
  // A change is put back while DrasiLib prepares it: a new object cannot be
  // built, or an object says that it cannot take its update.
  val witnessNoPutBackForANewObject = not(s.last.outcome == PutBack and s.last.kind == "stage")
  val witnessNoPutBackForAnAnswer = not(s.last.outcome == PutBack and s.last.kind == "ask")
  // U5. The graph builds a component while a change that changes every
  // component is prepared: the object has the settings from before the
  // change, and its update to take.
  val witnessNoBuildWhileAChangeIsPrepared = not(s.last.kind == "build" and s.change.phase == Preparing
    and COMPONENTS.forall(c => changedBy(c))
    and COMPONENTS.exists(c => node(c).active != 0 and node(c).active == s.change.previous.get(c) and node(c).update != NoUpdate))
  // U5. A component that had no object when DrasiLib began to apply a
  // change of every component is built with the settings of the change.
  val witnessNoBuildWithTheSettingsOfTheChange = not(s.last.kind == "build" and s.last.outcome == Done
    and s.change.phase == Applying and COMPONENTS.forall(c => changedBy(c))
    and COMPONENTS.exists(c => node(c).active == cfg(c) and node(c).staged == 0))
  // U5. An object cannot be built with the settings of the change, and the
  // change is put back.
  val witnessNoPutBackForABuild = not(s.last.outcome == PutBack and s.last.kind == "build")
  // A change is put back while DrasiLib applies it.
  val witnessNoPutBackForAnUpdate = not(s.last.outcome == PutBack and s.last.kind == "update")
  val witnessNoPutBackForAStart = not(s.last.outcome == PutBack and s.last.kind == "startComponent")
  val witnessNoPutBackAtTheLimit = not(s.last.kind == "timeLimit")
  // The host withdraws an open change that waits for a part.
  val witnessNoWithdrawn = not(s.last.kind == "withdraw")
  // After a put-back a component is switched back to the object of the
  // previous configuration.
  val witnessNoSwitchBack = not(s.last.kind == "switch" and lastEntry.reverses != 0)
  // After a put-back the configuration is the previous one and a component
  // is Failed.
  val witnessNoFailedAfterPutBack = not(graphStatus == Settled and lastEntry.reverses != 0
    and COMPONENTS.exists(c => node(c).state == Failed))
  // U5. A put-back before DrasiLib began to apply the change leaves a component
  // as it was that could not be built. (Every component is so here, and the
  // change was of one at least.)
  val witnessNoFailedCreationAfterPutBack = not(s.last.outcome == PutBack
    and COMPONENTS.forall(c => node(c).state == CreationFailed))
  // U5. DrasiLib had begun to apply the change, and the component could not be
  // built with the settings of the change either: that failure puts the change
  // back, and the component is built again. (Only the components that are built
  // again have no object here, so the one that failed is one of them.)
  val witnessNoBuildAgainAfterASecondFailure = not(s.last.kind == "build" and s.last.builtAgain != NO_COMPONENTS
    and COMPONENTS.filter(c => node(c).active == 0) == s.last.builtAgain)
  // U5. The component was built with the settings of the change, and had
  // started: the put-back takes that object away. (Only a component that has
  // started has data.)
  val witnessNoBuildAgainAfterItsNewObjectRan = not(s.last.builtAgain.exists(c => s.disk.contains(c)))
  // U5. Such a component cannot be built from its settings from before the
  // change, as before it: its creation is failed again.
  val witnessNoFailedCreationAfterTheBuildAgain = not(graphStatus == Settled and lastEntry.reverses != 0
    and COMPONENTS.exists(c => node(c).state == CreationFailed and s.disk.contains(c)))
  // After a put-back every component runs with the previous settings.
  val witnessNoRunningAfterPutBack = not(graphStatus == Settled and lastEntry.reverses != 0 and needsFixing == Set()
    and COMPONENTS.exists(c => node(c).state == Running))
  // A change of two components is applied whole.
  val witnessNoChangeAppliedWhole = not(s.last.kind == "endChange"
    and COMPONENTS.forall(c => s.last.previous.get(c) != cfg(c)))
  // A removal of an all-or-nothing change, after the change was applied.
  val witnessNoRemovalLast = not(s.last.kind == "remove" and lastEntry.mode == AllOrNothing)
  val witnessNoSuppliedRunning = not(COMPONENTS.exists(c => node(c).supplied and node(c).state == Running))
  // The instance does not keep its configuration any more, and it accepted
  // a definition after that.
  val witnessNoChangeInMemoryOnly = not(PERSISTENT and not(s.keeping) and s.revision > s.keptUntil + 1)
  // A new instance starts from the revision before the supplied object.
  val witnessNoInstanceFromThePointBefore = not(s.last.kind == "newInstance" and s.revision < s.last.revision)
  val witnessNoPutBackAtBuild = not(s.last.kind == "newInstance" and s.last.outcome == PutBack)
  // A shutdown erases the data of a component whose removal was accepted.
  val witnessNoDataErasedAtShutdown = not(s.last.kind == "shutdown" and s.last.erased != Set())
  // A shutdown while an open change is to remove a component: its data stays.
  val witnessNoDataKeptAtShutdownOfAnOpenChange = not(s.last.kind == "shutdown" and s.store.open
    and COMPONENTS.exists(c => cfg(c) == 0 and s.disk.contains(c)))
  val witnessNoDataErasedAtBuild = not(s.last.kind == "newInstance" and s.last.erased != Set())
  val witnessNoDataKeptAcrossInstances = not(s.last.kind == "newInstance" and s.disk != Set())
  val witnessNoSnapshotApplied = not(s.last.kind == "applySnapshot" and s.last.outcome == Accepted)
  val witnessNoSnapshotInMemoryOnly = not(PERSISTENT and not(s.keeping) and s.snapshots != s.store.snapshots)
  val witnessNoSnapshotRefused = not(s.last.kind == "takeSnapshot" and s.last.outcome == RefusedRequest)
  // The instance is started after the creation of a supplied object failed.
  val witnessNoStartWithAFailedSuppliedObject = not(s.last.kind == "start"
    and COMPONENTS.exists(c => node(c).supplied and node(c).state == CreationFailed))
}

// Best-effort changes of the example of the notes: `orders`, a source, and
// `big-orders`, a query. The builder's definition has `orders`. The host
// starts the instance, sends definitions with their refusals, and starts,
// stops and retries one component.
// check: drasilib_unit_best_effort invariant runsOnlyInARunningInstance holds
// check: drasilib_unit_best_effort invariant shutDownHasNoObject holds
// check: drasilib_unit_best_effort invariant newInstanceStartsFromItsConfiguration holds
// check: drasilib_unit_best_effort invariant aWaitIsNotAFailure holds
// check: drasilib_unit_best_effort invariant onlyAChangeGetsARevision holds
// check: drasilib_unit_best_effort invariant refusalsAndOperationsStoreNothing holds
// check: drasilib_unit_best_effort invariant acceptedIsStoredInOneStep holds
// check: drasilib_unit_best_effort invariant journalMatchesTheRevisions holds
// check: drasilib_unit_best_effort invariant journalEntriesDoNotChange holds
// check: drasilib_unit_best_effort invariant aRequestIsAcceptedOnce holds
// check: drasilib_unit_best_effort invariant nothingToFixMeansAsAccepted holds
// check: drasilib_unit_best_effort invariant everyGapIsInTheList holds
// check: drasilib_unit_best_effort invariant aFailedRemovalWaitsForARetry holds
// check: drasilib_unit_best_effort invariant failedUpdateIsAnError holds
// check: drasilib_unit_best_effort invariant onlyAllOrNothingIsPutBack holds
// check: drasilib_unit_best_effort invariant putBackRestoresTheConfiguration holds
// check: drasilib_unit_best_effort invariant putBackErasesNoData holds
// check: drasilib_unit_best_effort invariant openChangeIsTheLastEntry holds
// check: drasilib_unit_best_effort invariant anAppliedChangeIsWhole holds
// check: drasilib_unit_best_effort invariant anOpenChangeWaitsOnlyForAPart holds
// check: drasilib_unit_best_effort invariant stateIsOfTheActiveObject holds
// check: drasilib_unit_best_effort invariant oldObjectStaysWhenNewCannotBeBuilt holds
// check: drasilib_unit_best_effort invariant keepingEndsAtTheFirstSuppliedObject holds
// check: drasilib_unit_best_effort invariant storeHasTheConfigurationWhileKeeping holds
// check: drasilib_unit_best_effort invariant storeKeepsThePointBefore holds
// check: drasilib_unit_best_effort invariant dataOnlyOfComponents holds
// check: drasilib_unit_best_effort invariant snapshotsDoNotChange holds
// check: drasilib_unit_best_effort invariant exportIsTheStoredConfiguration holds
// check: drasilib_unit_best_effort invariant anOpenChangeDoesNotWaitWithoutEnd holds
// check: drasilib_unit_best_effort invariant everyOpenChangeHasATimeLimit holds
// check: drasilib_unit_best_effort invariant aStopKeepsTheObjects holds
// check: drasilib_unit_best_effort invariant aStartStartsWhatIsToRun holds
// check: drasilib_unit_best_effort invariant aDefinitionWithAFaultIsRefused holds
// check: drasilib_unit_best_effort invariant aRequestForALeftRevisionIsRefused holds
// check: drasilib_unit_best_effort invariant aRefusalHasItsCause holds
// check: drasilib_unit_best_effort invariant nothingIsBuiltWithoutItsPart holds
// check: drasilib_unit_best_effort invariant noObjectOfALostPartStays holds
// check: drasilib_unit_best_effort invariant anAcceptedDefinitionChangesSomething holds
// check: drasilib_unit_best_effort invariant aLaterDefinitionReplacesTheFailedObject holds
// check: drasilib_unit_best_effort invariant nothingIsAppliedWhilePreparing holds
// check: drasilib_unit_best_effort invariant aFailureWithTheNewSettingsPutsTheChangeBack holds
// check: drasilib_unit_best_effort invariant theReplacedObjectIsKeptWhileTheChangeIsOpen holds
// check: drasilib_unit_best_effort invariant onlyARemovedComponentLosesItsData holds
// check: drasilib_unit_best_effort invariant aSuppliedObjectIsNotBuiltAgain holds
// check: drasilib_unit_best_effort invariant noSnapshotWithASuppliedObject holds
// check: drasilib_unit_best_effort invariant aStartAfterAFailedCreationIsRefused holds
// check: drasilib_unit_best_effort invariant aRetryIsTheWayOutOfAFailedCreation holds
// check: drasilib_unit_best_effort invariant aRequestForWhatIsAlreadySoChangesNothing holds
// check: drasilib_unit_best_effort invariant aPutBackBuildsAFailedCreationAgain holds
// check: drasilib_unit_best_effort invariant aPutBackBeforeTheApplyLeavesAFailedCreation holds
// check: drasilib_unit_best_effort invariant witnessNoGraphAsAccepted violated -- witness
// check: drasilib_unit_best_effort invariant witnessNoRefusedFault violated -- witness
// check: drasilib_unit_best_effort invariant witnessNoRefusedRevision violated -- witness
// check: drasilib_unit_best_effort invariant witnessNoRepeatedRequest violated -- witness
// check: drasilib_unit_best_effort invariant witnessNoUnchangedDefinition violated -- witness
// check: drasilib_unit_best_effort invariant witnessNoStartLeavesAFailure violated -- witness
// check: drasilib_unit_best_effort invariant witnessNoStopKeepsTheObjects violated -- witness
// check: drasilib_unit_best_effort invariant witnessNoChangeWhileStopped violated -- witness
// check: drasilib_unit_best_effort invariant witnessNoFailedUpdate violated -- witness
// check: drasilib_unit_best_effort invariant witnessNoStartRefusedAfterFailedUpdate violated -- witness
// check: drasilib_unit_best_effort invariant witnessNoStartRefusedAfterFailedCreation violated -- witness
// check: drasilib_unit_best_effort invariant witnessNoRebuiltAfterFailedUpdate violated -- witness: the later definition asks for the settings that the object has, and the component is still built anew
// check: drasilib_unit_best_effort invariant witnessNoOldSettingsKept violated -- witness
// check: drasilib_unit_best_effort invariant witnessNoSwitch violated -- witness
// check: drasilib_unit_best_effort invariant witnessNoOldObjectDisposed violated -- witness
// check: drasilib_unit_best_effort invariant witnessNoNewObjectFailsToStart violated -- witness
// check: drasilib_unit_best_effort invariant witnessNoRemovalFailed violated -- witness
// check: drasilib_unit_best_effort temporal everyChangeEnds holds
// check: drasilib_unit_best_effort temporal theInstanceSettles holds
module drasilib_unit_best_effort {
  import drasilib_unit(
    N = 2, VERSIONS = 2, PERSISTENT = false,
    FIRST = Map(0 -> 1, 1 -> 0),
    AUTO_START = Set(0, 1), USES = Set(), SUPPLIABLE = Set(),
    KINDS = Set("InPlace", "Recreate"),
    ALLOWED = Set("apply", "refusals", "operate", "instance"),
    SNAPSHOT_NAMES = Set(),
    MAX_CHANGES = 2, MAX_OPERATIONS = 1, MAX_FAULTS = 2, MAX_INSTANCES = 1
  ).*
}

// The requests for one component. `orders` is to run, and `big-orders` is
// not. The host starts and stops the instance, and it starts, stops and
// retries one component, three times in all. A build, a start and a running
// component can fail, twice in all. No definition is sent.
// check: drasilib_unit_requests invariant runsOnlyInARunningInstance holds
// check: drasilib_unit_requests invariant aWaitIsNotAFailure holds
// check: drasilib_unit_requests invariant onlyAChangeGetsARevision holds
// check: drasilib_unit_requests invariant refusalsAndOperationsStoreNothing holds
// check: drasilib_unit_requests invariant nothingToFixMeansAsAccepted holds
// check: drasilib_unit_requests invariant everyGapIsInTheList holds
// check: drasilib_unit_requests invariant stateIsOfTheActiveObject holds
// check: drasilib_unit_requests invariant aStopKeepsTheObjects holds
// check: drasilib_unit_requests invariant aStartStartsWhatIsToRun holds
// check: drasilib_unit_requests invariant aStartAfterAFailedCreationIsRefused holds
// check: drasilib_unit_requests invariant aRetryIsTheWayOutOfAFailedCreation holds
// check: drasilib_unit_requests invariant aRequestForWhatIsAlreadySoChangesNothing holds
// check: drasilib_unit_requests invariant witnessNoStartRefusedAfterFailedCreation violated -- witness: a start request after a failed creation is refused
// check: drasilib_unit_requests invariant witnessNoRetryAfterFailedCreation violated -- witness: a retry after a failed creation is accepted, and the graph builds the component again
// check: drasilib_unit_requests invariant witnessNoStartOfARunningComponent violated -- witness: a start request for a component that runs is answered, and nothing changes
// check: drasilib_unit_requests invariant witnessNoStopOfAStoppedComponent violated -- witness: a stop request for a component that is stopped and is not to run is answered, and nothing changes
// check: drasilib_unit_requests temporal theInstanceSettles holds
module drasilib_unit_requests {
  import drasilib_unit(
    N = 2, VERSIONS = 1, PERSISTENT = false,
    FIRST = Map(0 -> 1, 1 -> 1),
    AUTO_START = Set(0), USES = Set(), SUPPLIABLE = Set(),
    KINDS = Set("InPlace"),
    ALLOWED = Set("operate", "instance"),
    SNAPSHOT_NAMES = Set(),
    MAX_CHANGES = 0, MAX_OPERATIONS = 3, MAX_FAULTS = 2, MAX_INSTANCES = 1
  ).*
}

// All-or-nothing changes of `orders` and `big-orders`, which the builder's
// definition has. A change updates, removes and adds them in one bundle,
// and its time limit can pass.
// check: drasilib_unit_all_or_nothing invariant runsOnlyInARunningInstance holds
// check: drasilib_unit_all_or_nothing invariant shutDownHasNoObject holds
// check: drasilib_unit_all_or_nothing invariant newInstanceStartsFromItsConfiguration holds
// check: drasilib_unit_all_or_nothing invariant aWaitIsNotAFailure holds
// check: drasilib_unit_all_or_nothing invariant onlyAChangeGetsARevision holds
// check: drasilib_unit_all_or_nothing invariant refusalsAndOperationsStoreNothing holds
// check: drasilib_unit_all_or_nothing invariant acceptedIsStoredInOneStep holds
// check: drasilib_unit_all_or_nothing invariant journalMatchesTheRevisions holds
// check: drasilib_unit_all_or_nothing invariant journalEntriesDoNotChange holds
// check: drasilib_unit_all_or_nothing invariant aRequestIsAcceptedOnce holds
// check: drasilib_unit_all_or_nothing invariant nothingToFixMeansAsAccepted holds
// check: drasilib_unit_all_or_nothing invariant everyGapIsInTheList holds
// check: drasilib_unit_all_or_nothing invariant aFailedRemovalWaitsForARetry holds
// check: drasilib_unit_all_or_nothing invariant failedUpdateIsAnError holds
// check: drasilib_unit_all_or_nothing invariant onlyAllOrNothingIsPutBack holds
// check: drasilib_unit_all_or_nothing invariant putBackRestoresTheConfiguration holds
// check: drasilib_unit_all_or_nothing invariant putBackErasesNoData holds
// check: drasilib_unit_all_or_nothing invariant openChangeIsTheLastEntry holds
// check: drasilib_unit_all_or_nothing invariant anAppliedChangeIsWhole holds
// check: drasilib_unit_all_or_nothing invariant anOpenChangeWaitsOnlyForAPart holds
// check: drasilib_unit_all_or_nothing invariant stateIsOfTheActiveObject holds
// check: drasilib_unit_all_or_nothing invariant oldObjectStaysWhenNewCannotBeBuilt holds
// check: drasilib_unit_all_or_nothing invariant keepingEndsAtTheFirstSuppliedObject holds
// check: drasilib_unit_all_or_nothing invariant storeHasTheConfigurationWhileKeeping holds
// check: drasilib_unit_all_or_nothing invariant storeKeepsThePointBefore holds
// check: drasilib_unit_all_or_nothing invariant dataOnlyOfComponents holds
// check: drasilib_unit_all_or_nothing invariant snapshotsDoNotChange holds
// check: drasilib_unit_all_or_nothing invariant exportIsTheStoredConfiguration holds
// check: drasilib_unit_all_or_nothing invariant anOpenChangeDoesNotWaitWithoutEnd holds
// check: drasilib_unit_all_or_nothing invariant everyOpenChangeHasATimeLimit holds
// check: drasilib_unit_all_or_nothing invariant aStopKeepsTheObjects holds
// check: drasilib_unit_all_or_nothing invariant aStartStartsWhatIsToRun holds
// check: drasilib_unit_all_or_nothing invariant aDefinitionWithAFaultIsRefused holds
// check: drasilib_unit_all_or_nothing invariant aRequestForALeftRevisionIsRefused holds
// check: drasilib_unit_all_or_nothing invariant aRefusalHasItsCause holds
// check: drasilib_unit_all_or_nothing invariant nothingIsBuiltWithoutItsPart holds
// check: drasilib_unit_all_or_nothing invariant noObjectOfALostPartStays holds
// check: drasilib_unit_all_or_nothing invariant anAcceptedDefinitionChangesSomething holds
// check: drasilib_unit_all_or_nothing invariant aLaterDefinitionReplacesTheFailedObject holds
// check: drasilib_unit_all_or_nothing invariant nothingIsAppliedWhilePreparing holds
// check: drasilib_unit_all_or_nothing invariant aFailureWithTheNewSettingsPutsTheChangeBack holds
// check: drasilib_unit_all_or_nothing invariant theReplacedObjectIsKeptWhileTheChangeIsOpen holds
// check: drasilib_unit_all_or_nothing invariant onlyARemovedComponentLosesItsData holds
// check: drasilib_unit_all_or_nothing invariant aSuppliedObjectIsNotBuiltAgain holds
// check: drasilib_unit_all_or_nothing invariant noSnapshotWithASuppliedObject holds
// check: drasilib_unit_all_or_nothing invariant aStartAfterAFailedCreationIsRefused holds
// check: drasilib_unit_all_or_nothing invariant aRetryIsTheWayOutOfAFailedCreation holds
// check: drasilib_unit_all_or_nothing invariant aRequestForWhatIsAlreadySoChangesNothing holds
// check: drasilib_unit_all_or_nothing invariant aPutBackBuildsAFailedCreationAgain holds
// check: drasilib_unit_all_or_nothing invariant aPutBackBeforeTheApplyLeavesAFailedCreation holds
// check: drasilib_unit_all_or_nothing invariant witnessNoGraphAsAccepted violated -- witness
// check: drasilib_unit_all_or_nothing invariant witnessNoRefusedWhileOpen violated -- witness
// check: drasilib_unit_all_or_nothing invariant witnessNoPutBackForANewObject violated -- witness
// check: drasilib_unit_all_or_nothing invariant witnessNoPutBackForAnAnswer violated -- witness
// check: drasilib_unit_all_or_nothing invariant witnessNoBuildWhileAChangeIsPrepared violated -- witness: the graph builds a component while its change is prepared, from the settings from before the change
// check: drasilib_unit_all_or_nothing invariant witnessNoBuildWithTheSettingsOfTheChange violated -- witness: a component with no object is built with the settings of the change after DrasiLib began to apply it
// check: drasilib_unit_all_or_nothing invariant witnessNoPutBackForABuild violated -- witness: that build fails, and the change is put back
// check: drasilib_unit_all_or_nothing invariant witnessNoPutBackForAnUpdate violated -- witness
// check: drasilib_unit_all_or_nothing invariant witnessNoPutBackForAStart violated -- witness
// check: drasilib_unit_all_or_nothing invariant witnessNoPutBackAtTheLimit violated -- witness
// check: drasilib_unit_all_or_nothing invariant witnessNoSwitchBack violated -- witness
// check: drasilib_unit_all_or_nothing invariant witnessNoFailedAfterPutBack violated -- witness
// check: drasilib_unit_all_or_nothing invariant witnessNoFailedCreationAfterPutBack violated -- witness: a put-back before the apply leaves a component CreationFailed that could not be built
// check: drasilib_unit_all_or_nothing invariant witnessNoBuildAgainAfterASecondFailure violated -- witness: it could not be built with the settings of the change either, and the put-back builds it again from its settings from before
// check: drasilib_unit_all_or_nothing invariant witnessNoBuildAgainAfterItsNewObjectRan violated -- witness: it ran with the settings of the change, and the put-back takes that object away and builds it again
// check: drasilib_unit_all_or_nothing invariant witnessNoFailedCreationAfterTheBuildAgain violated -- witness: its settings from before cannot be built again, so it is CreationFailed after the put-back
// check: drasilib_unit_all_or_nothing invariant witnessNoRunningAfterPutBack violated -- witness
// check: drasilib_unit_all_or_nothing invariant witnessNoChangeAppliedWhole violated -- witness
// check: drasilib_unit_all_or_nothing invariant witnessNoRemovalLast violated -- witness
// check: drasilib_unit_all_or_nothing temporal everyChangeEnds holds
// check: drasilib_unit_all_or_nothing temporal theInstanceSettles holds
// check: drasilib_unit_all_or_nothing temporal theInstanceSettlesWithNoStepTaken violated -- witness: a definition is accepted, and then no step is taken
module drasilib_unit_all_or_nothing {
  import drasilib_unit(
    N = 2, VERSIONS = 2, PERSISTENT = false,
    FIRST = Map(0 -> 1, 1 -> 1),
    AUTO_START = Set(0, 1), USES = Set(), SUPPLIABLE = Set(),
    KINDS = Set("InPlace", "Recreate"),
    ALLOWED = Set("apply", "allOrNothing", "limit"),
    SNAPSHOT_NAMES = Set(),
    MAX_CHANGES = 2, MAX_OPERATIONS = 0, MAX_FAULTS = 2, MAX_INSTANCES = 1
  ).*
}

// A part that can be absent: `big-orders` is built with the store `disk`.
// A definition is accepted while `disk` is absent, and an all-or-nothing
// change waits for it.
// check: drasilib_unit_wait invariant runsOnlyInARunningInstance holds
// check: drasilib_unit_wait invariant shutDownHasNoObject holds
// check: drasilib_unit_wait invariant newInstanceStartsFromItsConfiguration holds
// check: drasilib_unit_wait invariant aWaitIsNotAFailure holds
// check: drasilib_unit_wait invariant onlyAChangeGetsARevision holds
// check: drasilib_unit_wait invariant refusalsAndOperationsStoreNothing holds
// check: drasilib_unit_wait invariant acceptedIsStoredInOneStep holds
// check: drasilib_unit_wait invariant journalMatchesTheRevisions holds
// check: drasilib_unit_wait invariant journalEntriesDoNotChange holds
// check: drasilib_unit_wait invariant aRequestIsAcceptedOnce holds
// check: drasilib_unit_wait invariant nothingToFixMeansAsAccepted holds
// check: drasilib_unit_wait invariant everyGapIsInTheList holds
// check: drasilib_unit_wait invariant aFailedRemovalWaitsForARetry holds
// check: drasilib_unit_wait invariant failedUpdateIsAnError holds
// check: drasilib_unit_wait invariant onlyAllOrNothingIsPutBack holds
// check: drasilib_unit_wait invariant putBackRestoresTheConfiguration holds
// check: drasilib_unit_wait invariant putBackErasesNoData holds
// check: drasilib_unit_wait invariant openChangeIsTheLastEntry holds
// check: drasilib_unit_wait invariant anAppliedChangeIsWhole holds
// check: drasilib_unit_wait invariant anOpenChangeWaitsOnlyForAPart holds
// check: drasilib_unit_wait invariant stateIsOfTheActiveObject holds
// check: drasilib_unit_wait invariant oldObjectStaysWhenNewCannotBeBuilt holds
// check: drasilib_unit_wait invariant keepingEndsAtTheFirstSuppliedObject holds
// check: drasilib_unit_wait invariant storeHasTheConfigurationWhileKeeping holds
// check: drasilib_unit_wait invariant storeKeepsThePointBefore holds
// check: drasilib_unit_wait invariant dataOnlyOfComponents holds
// check: drasilib_unit_wait invariant snapshotsDoNotChange holds
// check: drasilib_unit_wait invariant exportIsTheStoredConfiguration holds
// check: drasilib_unit_wait invariant anOpenChangeDoesNotWaitWithoutEnd holds
// check: drasilib_unit_wait invariant everyOpenChangeHasATimeLimit holds
// check: drasilib_unit_wait invariant aStopKeepsTheObjects holds
// check: drasilib_unit_wait invariant aStartStartsWhatIsToRun holds
// check: drasilib_unit_wait invariant aDefinitionWithAFaultIsRefused holds
// check: drasilib_unit_wait invariant aRequestForALeftRevisionIsRefused holds
// check: drasilib_unit_wait invariant aRefusalHasItsCause holds
// check: drasilib_unit_wait invariant nothingIsBuiltWithoutItsPart holds
// check: drasilib_unit_wait invariant noObjectOfALostPartStays holds
// check: drasilib_unit_wait invariant anAcceptedDefinitionChangesSomething holds
// check: drasilib_unit_wait invariant aLaterDefinitionReplacesTheFailedObject holds
// check: drasilib_unit_wait invariant nothingIsAppliedWhilePreparing holds
// check: drasilib_unit_wait invariant aFailureWithTheNewSettingsPutsTheChangeBack holds
// check: drasilib_unit_wait invariant theReplacedObjectIsKeptWhileTheChangeIsOpen holds
// check: drasilib_unit_wait invariant onlyARemovedComponentLosesItsData holds
// check: drasilib_unit_wait invariant aSuppliedObjectIsNotBuiltAgain holds
// check: drasilib_unit_wait invariant noSnapshotWithASuppliedObject holds
// check: drasilib_unit_wait invariant aStartAfterAFailedCreationIsRefused holds
// check: drasilib_unit_wait invariant aRetryIsTheWayOutOfAFailedCreation holds
// check: drasilib_unit_wait invariant aRequestForWhatIsAlreadySoChangesNothing holds
// check: drasilib_unit_wait invariant aPutBackBuildsAFailedCreationAgain holds
// check: drasilib_unit_wait invariant aPutBackBeforeTheApplyLeavesAFailedCreation holds
// check: drasilib_unit_wait invariant witnessNoAcceptedAndWaits violated -- witness
// check: drasilib_unit_wait invariant witnessNoPutBackAtTheLimit violated -- witness
// check: drasilib_unit_wait invariant witnessNoWithdrawn violated -- witness
// check: drasilib_unit_wait invariant witnessNoFailedRemovalWithoutItsPart violated -- witness: the removal of `big-orders` failed, `disk` went away, and `big-orders` still has its object
// check: drasilib_unit_wait invariant witnessNoRefusedWhileOpen violated -- witness
// check: drasilib_unit_wait temporal everyChangeEnds holds
// check: drasilib_unit_wait temporal theInstanceSettles holds
// check: drasilib_unit_wait temporal everyChangeEndsWithoutItsLimit violated -- witness: the part leaves again each time that it arrived, and the change stays open
module drasilib_unit_wait {
  import drasilib_unit(
    N = 2, VERSIONS = 2, PERSISTENT = false,
    FIRST = Map(0 -> 1, 1 -> 0),
    AUTO_START = Set(0, 1), USES = Set(1), SUPPLIABLE = Set(),
    KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "allOrNothing", "limit", "withdraw", "part"),
    SNAPSHOT_NAMES = Set(),
    MAX_CHANGES = 2, MAX_OPERATIONS = 0, MAX_FAULTS = 1, MAX_INSTANCES = 1
  ).*
}

// The removal of `email`, which is built with the store `vault`. The removal
// can fail, `vault` can go away and come back, and the host can ask one time
// for a retry.
// check: drasilib_unit_removal invariant aFailedRemovalWaitsForARetry holds
// check: drasilib_unit_removal invariant everyGapIsInTheList holds
// check: drasilib_unit_removal invariant nothingToFixMeansAsAccepted holds
// check: drasilib_unit_removal invariant nothingIsBuiltWithoutItsPart holds
// check: drasilib_unit_removal invariant stateIsOfTheActiveObject holds
// check: drasilib_unit_removal invariant dataOnlyOfComponents holds
// check: drasilib_unit_removal invariant onlyARemovedComponentLosesItsData holds
// check: drasilib_unit_removal invariant refusalsAndOperationsStoreNothing holds
// check: drasilib_unit_removal invariant witnessNoFailedRemovalWithoutItsPart violated -- witness: the removal of `email` failed, `vault` went away, and `email` still has its object
// check: drasilib_unit_removal invariant witnessNoRetriedRemovalWithoutItsPart violated -- witness: `email` leaves after a retry, and `vault` is still away
// check: drasilib_unit_removal temporal theInstanceSettles holds
module drasilib_unit_removal {
  import drasilib_unit(
    N = 1, VERSIONS = 1, PERSISTENT = false,
    FIRST = Map(0 -> 1),
    AUTO_START = Set(0), USES = Set(0), SUPPLIABLE = Set(),
    KINDS = Set("InPlace"),
    ALLOWED = Set("apply", "operate", "part"),
    SNAPSHOT_NAMES = Set(),
    MAX_CHANGES = 1, MAX_OPERATIONS = 1, MAX_FAULTS = 1, MAX_INSTANCES = 1
  ).*
}

// A store that keeps the configuration on disk, and a program that can
// supply the object of `email`, a reaction. The process ends at any time,
// and a new process builds a new instance from the store.
// check: drasilib_unit_store invariant runsOnlyInARunningInstance holds
// check: drasilib_unit_store invariant shutDownHasNoObject holds
// check: drasilib_unit_store invariant aShutdownErasesWhatIsRemoved holds
// check: drasilib_unit_store invariant newInstanceStartsFromItsConfiguration holds
// check: drasilib_unit_store invariant aWaitIsNotAFailure holds
// check: drasilib_unit_store invariant onlyAChangeGetsARevision holds
// check: drasilib_unit_store invariant refusalsAndOperationsStoreNothing holds
// check: drasilib_unit_store invariant acceptedIsStoredInOneStep holds
// check: drasilib_unit_store invariant journalMatchesTheRevisions holds
// check: drasilib_unit_store invariant journalEntriesDoNotChange holds
// check: drasilib_unit_store invariant aRequestIsAcceptedOnce holds
// check: drasilib_unit_store invariant nothingToFixMeansAsAccepted holds
// check: drasilib_unit_store invariant everyGapIsInTheList holds
// check: drasilib_unit_store invariant aFailedRemovalWaitsForARetry holds
// check: drasilib_unit_store invariant failedUpdateIsAnError holds
// check: drasilib_unit_store invariant onlyAllOrNothingIsPutBack holds
// check: drasilib_unit_store invariant putBackRestoresTheConfiguration holds
// check: drasilib_unit_store invariant putBackErasesNoData holds
// check: drasilib_unit_store invariant openChangeIsTheLastEntry holds
// check: drasilib_unit_store invariant anAppliedChangeIsWhole holds
// check: drasilib_unit_store invariant anOpenChangeWaitsOnlyForAPart holds
// check: drasilib_unit_store invariant stateIsOfTheActiveObject holds
// check: drasilib_unit_store invariant oldObjectStaysWhenNewCannotBeBuilt holds
// check: drasilib_unit_store invariant keepingEndsAtTheFirstSuppliedObject holds
// check: drasilib_unit_store invariant storeHasTheConfigurationWhileKeeping holds
// check: drasilib_unit_store invariant storeKeepsThePointBefore holds
// check: drasilib_unit_store invariant dataOnlyOfComponents holds
// check: drasilib_unit_store invariant snapshotsDoNotChange holds
// check: drasilib_unit_store invariant exportIsTheStoredConfiguration holds
// check: drasilib_unit_store invariant anOpenChangeDoesNotWaitWithoutEnd holds
// check: drasilib_unit_store invariant everyOpenChangeHasATimeLimit holds
// check: drasilib_unit_store invariant aStopKeepsTheObjects holds
// check: drasilib_unit_store invariant aStartStartsWhatIsToRun holds
// check: drasilib_unit_store invariant aDefinitionWithAFaultIsRefused holds
// check: drasilib_unit_store invariant aRequestForALeftRevisionIsRefused holds
// check: drasilib_unit_store invariant aRefusalHasItsCause holds
// check: drasilib_unit_store invariant nothingIsBuiltWithoutItsPart holds
// check: drasilib_unit_store invariant noObjectOfALostPartStays holds
// check: drasilib_unit_store invariant anAcceptedDefinitionChangesSomething holds
// check: drasilib_unit_store invariant aLaterDefinitionReplacesTheFailedObject holds
// check: drasilib_unit_store invariant nothingIsAppliedWhilePreparing holds
// check: drasilib_unit_store invariant aFailureWithTheNewSettingsPutsTheChangeBack holds
// check: drasilib_unit_store invariant theReplacedObjectIsKeptWhileTheChangeIsOpen holds
// check: drasilib_unit_store invariant onlyARemovedComponentLosesItsData holds
// check: drasilib_unit_store invariant aSuppliedObjectIsNotBuiltAgain holds
// check: drasilib_unit_store invariant noSnapshotWithASuppliedObject holds
// check: drasilib_unit_store invariant aStartAfterAFailedCreationIsRefused holds
// check: drasilib_unit_store invariant aRetryIsTheWayOutOfAFailedCreation holds
// check: drasilib_unit_store invariant aRequestForWhatIsAlreadySoChangesNothing holds
// check: drasilib_unit_store invariant aPutBackBuildsAFailedCreationAgain holds
// check: drasilib_unit_store invariant aPutBackBeforeTheApplyLeavesAFailedCreation holds
// check: drasilib_unit_store invariant witnessNoStartWithAFailedSuppliedObject violated -- witness
// check: drasilib_unit_store invariant witnessNoSuppliedRunning violated -- witness
// check: drasilib_unit_store invariant witnessNoChangeInMemoryOnly violated -- witness
// check: drasilib_unit_store invariant witnessNoInstanceFromThePointBefore violated -- witness
// check: drasilib_unit_store invariant witnessNoPutBackAtBuild violated -- witness
// check: drasilib_unit_store invariant witnessNoDataErasedAtBuild violated -- witness
// check: drasilib_unit_store invariant witnessNoDataKeptAcrossInstances violated -- witness
// check: drasilib_unit_store invariant witnessNoShutDown violated -- witness
// check: drasilib_unit_store invariant witnessNoDataErasedAtShutdown violated -- witness
// check: drasilib_unit_store invariant witnessNoDataKeptAtShutdownOfAnOpenChange violated -- witness: the open change was to remove a component, and its data stays
module drasilib_unit_store {
  import drasilib_unit(
    N = 2, VERSIONS = 2, PERSISTENT = true,
    FIRST = Map(0 -> 1, 1 -> 0),
    AUTO_START = Set(0, 1), USES = Set(), SUPPLIABLE = Set(1),
    KINDS = Set("InPlace"),
    ALLOWED = Set("apply", "allOrNothing", "provide", "shutdown", "newInstance"),
    SNAPSHOT_NAMES = Set(),
    MAX_CHANGES = 3, MAX_OPERATIONS = 0, MAX_FAULTS = 1, MAX_INSTANCES = 2
  ).*
}

// The whole-run checks of the example above, with two definitions in place
// of three. With three, a check of whole runs needs about ten minutes.
// check: drasilib_unit_store_finish temporal everyChangeEnds holds
// check: drasilib_unit_store_finish temporal theInstanceSettles holds
module drasilib_unit_store_finish {
  import drasilib_unit(
    N = 2, VERSIONS = 2, PERSISTENT = true,
    FIRST = Map(0 -> 1, 1 -> 0),
    AUTO_START = Set(0, 1), USES = Set(), SUPPLIABLE = Set(1),
    KINDS = Set("InPlace"),
    ALLOWED = Set("apply", "allOrNothing", "provide", "shutdown", "newInstance"),
    SNAPSHOT_NAMES = Set(),
    MAX_CHANGES = 2, MAX_OPERATIONS = 0, MAX_FAULTS = 1, MAX_INSTANCES = 2
  ).*
}

// Snapshots of a configuration that the store keeps, with a supplied
// object.
// check: drasilib_unit_snapshots invariant runsOnlyInARunningInstance holds
// check: drasilib_unit_snapshots invariant shutDownHasNoObject holds
// check: drasilib_unit_snapshots invariant newInstanceStartsFromItsConfiguration holds
// check: drasilib_unit_snapshots invariant aWaitIsNotAFailure holds
// check: drasilib_unit_snapshots invariant onlyAChangeGetsARevision holds
// check: drasilib_unit_snapshots invariant refusalsAndOperationsStoreNothing holds
// check: drasilib_unit_snapshots invariant acceptedIsStoredInOneStep holds
// check: drasilib_unit_snapshots invariant journalMatchesTheRevisions holds
// check: drasilib_unit_snapshots invariant journalEntriesDoNotChange holds
// check: drasilib_unit_snapshots invariant aRequestIsAcceptedOnce holds
// check: drasilib_unit_snapshots invariant nothingToFixMeansAsAccepted holds
// check: drasilib_unit_snapshots invariant everyGapIsInTheList holds
// check: drasilib_unit_snapshots invariant aFailedRemovalWaitsForARetry holds
// check: drasilib_unit_snapshots invariant failedUpdateIsAnError holds
// check: drasilib_unit_snapshots invariant onlyAllOrNothingIsPutBack holds
// check: drasilib_unit_snapshots invariant putBackRestoresTheConfiguration holds
// check: drasilib_unit_snapshots invariant putBackErasesNoData holds
// check: drasilib_unit_snapshots invariant openChangeIsTheLastEntry holds
// check: drasilib_unit_snapshots invariant anAppliedChangeIsWhole holds
// check: drasilib_unit_snapshots invariant anOpenChangeWaitsOnlyForAPart holds
// check: drasilib_unit_snapshots invariant stateIsOfTheActiveObject holds
// check: drasilib_unit_snapshots invariant oldObjectStaysWhenNewCannotBeBuilt holds
// check: drasilib_unit_snapshots invariant keepingEndsAtTheFirstSuppliedObject holds
// check: drasilib_unit_snapshots invariant storeHasTheConfigurationWhileKeeping holds
// check: drasilib_unit_snapshots invariant storeKeepsThePointBefore holds
// check: drasilib_unit_snapshots invariant dataOnlyOfComponents holds
// check: drasilib_unit_snapshots invariant snapshotsDoNotChange holds
// check: drasilib_unit_snapshots invariant exportIsTheStoredConfiguration holds
// check: drasilib_unit_snapshots invariant anOpenChangeDoesNotWaitWithoutEnd holds
// check: drasilib_unit_snapshots invariant everyOpenChangeHasATimeLimit holds
// check: drasilib_unit_snapshots invariant aStopKeepsTheObjects holds
// check: drasilib_unit_snapshots invariant aStartStartsWhatIsToRun holds
// check: drasilib_unit_snapshots invariant aDefinitionWithAFaultIsRefused holds
// check: drasilib_unit_snapshots invariant aRequestForALeftRevisionIsRefused holds
// check: drasilib_unit_snapshots invariant aRefusalHasItsCause holds
// check: drasilib_unit_snapshots invariant nothingIsBuiltWithoutItsPart holds
// check: drasilib_unit_snapshots invariant noObjectOfALostPartStays holds
// check: drasilib_unit_snapshots invariant anAcceptedDefinitionChangesSomething holds
// check: drasilib_unit_snapshots invariant aLaterDefinitionReplacesTheFailedObject holds
// check: drasilib_unit_snapshots invariant nothingIsAppliedWhilePreparing holds
// check: drasilib_unit_snapshots invariant aFailureWithTheNewSettingsPutsTheChangeBack holds
// check: drasilib_unit_snapshots invariant theReplacedObjectIsKeptWhileTheChangeIsOpen holds
// check: drasilib_unit_snapshots invariant onlyARemovedComponentLosesItsData holds
// check: drasilib_unit_snapshots invariant aSuppliedObjectIsNotBuiltAgain holds
// check: drasilib_unit_snapshots invariant noSnapshotWithASuppliedObject holds
// check: drasilib_unit_snapshots invariant aStartAfterAFailedCreationIsRefused holds
// check: drasilib_unit_snapshots invariant aRetryIsTheWayOutOfAFailedCreation holds
// check: drasilib_unit_snapshots invariant aRequestForWhatIsAlreadySoChangesNothing holds
// check: drasilib_unit_snapshots invariant aPutBackBuildsAFailedCreationAgain holds
// check: drasilib_unit_snapshots invariant aPutBackBeforeTheApplyLeavesAFailedCreation holds
// check: drasilib_unit_snapshots invariant witnessNoSnapshotApplied violated -- witness
// check: drasilib_unit_snapshots invariant witnessNoSnapshotInMemoryOnly violated -- witness
// check: drasilib_unit_snapshots invariant witnessNoSnapshotRefused violated -- witness
// check: drasilib_unit_snapshots temporal everyChangeEnds holds
// check: drasilib_unit_snapshots temporal theInstanceSettles holds
module drasilib_unit_snapshots {
  import drasilib_unit(
    N = 2, VERSIONS = 2, PERSISTENT = true,
    FIRST = Map(0 -> 1, 1 -> 0),
    AUTO_START = Set(0, 1), USES = Set(), SUPPLIABLE = Set(1),
    KINDS = Set("InPlace"),
    ALLOWED = Set("apply", "snapshot", "provide", "newInstance"),
    SNAPSHOT_NAMES = Set("a"),
    MAX_CHANGES = 3, MAX_OPERATIONS = 2, MAX_FAULTS = 0, MAX_INSTANCES = 2
  ).*
}

// A store that keeps the configuration in memory: a new instance starts
// from the builder's definition.
// check: drasilib_unit_memory invariant runsOnlyInARunningInstance holds
// check: drasilib_unit_memory invariant shutDownHasNoObject holds
// check: drasilib_unit_memory invariant aShutdownErasesWhatIsRemoved holds
// check: drasilib_unit_memory invariant newInstanceStartsFromItsConfiguration holds
// check: drasilib_unit_memory invariant aWaitIsNotAFailure holds
// check: drasilib_unit_memory invariant onlyAChangeGetsARevision holds
// check: drasilib_unit_memory invariant refusalsAndOperationsStoreNothing holds
// check: drasilib_unit_memory invariant acceptedIsStoredInOneStep holds
// check: drasilib_unit_memory invariant journalMatchesTheRevisions holds
// check: drasilib_unit_memory invariant journalEntriesDoNotChange holds
// check: drasilib_unit_memory invariant aRequestIsAcceptedOnce holds
// check: drasilib_unit_memory invariant nothingToFixMeansAsAccepted holds
// check: drasilib_unit_memory invariant everyGapIsInTheList holds
// check: drasilib_unit_memory invariant aFailedRemovalWaitsForARetry holds
// check: drasilib_unit_memory invariant failedUpdateIsAnError holds
// check: drasilib_unit_memory invariant onlyAllOrNothingIsPutBack holds
// check: drasilib_unit_memory invariant putBackRestoresTheConfiguration holds
// check: drasilib_unit_memory invariant putBackErasesNoData holds
// check: drasilib_unit_memory invariant openChangeIsTheLastEntry holds
// check: drasilib_unit_memory invariant anAppliedChangeIsWhole holds
// check: drasilib_unit_memory invariant anOpenChangeWaitsOnlyForAPart holds
// check: drasilib_unit_memory invariant stateIsOfTheActiveObject holds
// check: drasilib_unit_memory invariant oldObjectStaysWhenNewCannotBeBuilt holds
// check: drasilib_unit_memory invariant keepingEndsAtTheFirstSuppliedObject holds
// check: drasilib_unit_memory invariant storeHasTheConfigurationWhileKeeping holds
// check: drasilib_unit_memory invariant storeKeepsThePointBefore holds
// check: drasilib_unit_memory invariant dataOnlyOfComponents holds
// check: drasilib_unit_memory invariant snapshotsDoNotChange holds
// check: drasilib_unit_memory invariant exportIsTheStoredConfiguration holds
// check: drasilib_unit_memory invariant anOpenChangeDoesNotWaitWithoutEnd holds
// check: drasilib_unit_memory invariant everyOpenChangeHasATimeLimit holds
// check: drasilib_unit_memory invariant aStopKeepsTheObjects holds
// check: drasilib_unit_memory invariant aStartStartsWhatIsToRun holds
// check: drasilib_unit_memory invariant aDefinitionWithAFaultIsRefused holds
// check: drasilib_unit_memory invariant aRequestForALeftRevisionIsRefused holds
// check: drasilib_unit_memory invariant aRefusalHasItsCause holds
// check: drasilib_unit_memory invariant nothingIsBuiltWithoutItsPart holds
// check: drasilib_unit_memory invariant noObjectOfALostPartStays holds
// check: drasilib_unit_memory invariant anAcceptedDefinitionChangesSomething holds
// check: drasilib_unit_memory invariant aLaterDefinitionReplacesTheFailedObject holds
// check: drasilib_unit_memory invariant nothingIsAppliedWhilePreparing holds
// check: drasilib_unit_memory invariant aFailureWithTheNewSettingsPutsTheChangeBack holds
// check: drasilib_unit_memory invariant theReplacedObjectIsKeptWhileTheChangeIsOpen holds
// check: drasilib_unit_memory invariant onlyARemovedComponentLosesItsData holds
// check: drasilib_unit_memory invariant aSuppliedObjectIsNotBuiltAgain holds
// check: drasilib_unit_memory invariant noSnapshotWithASuppliedObject holds
// check: drasilib_unit_memory invariant aStartAfterAFailedCreationIsRefused holds
// check: drasilib_unit_memory invariant aRetryIsTheWayOutOfAFailedCreation holds
// check: drasilib_unit_memory invariant aRequestForWhatIsAlreadySoChangesNothing holds
// check: drasilib_unit_memory invariant aPutBackBuildsAFailedCreationAgain holds
// check: drasilib_unit_memory invariant aPutBackBeforeTheApplyLeavesAFailedCreation holds
// check: drasilib_unit_memory invariant witnessNoInstanceFromThePointBefore violated -- witness: the new instance starts from the builder's definition
// check: drasilib_unit_memory invariant witnessNoShutDown violated -- witness
// check: drasilib_unit_memory invariant witnessNoDataErasedAtShutdown violated -- witness: the removal of a component was accepted, and a shutdown erases its data
// check: drasilib_unit_memory temporal everyChangeEnds holds
// check: drasilib_unit_memory temporal theInstanceSettles holds
module drasilib_unit_memory {
  import drasilib_unit(
    N = 2, VERSIONS = 2, PERSISTENT = false,
    FIRST = Map(0 -> 1, 1 -> 0),
    AUTO_START = Set(0, 1), USES = Set(), SUPPLIABLE = Set(),
    KINDS = Set("Recreate"),
    ALLOWED = Set("apply", "instance", "shutdown", "newInstance"),
    SNAPSHOT_NAMES = Set(),
    MAX_CHANGES = 2, MAX_OPERATIONS = 0, MAX_FAULTS = 1, MAX_INSTANCES = 2
  ).*
}
