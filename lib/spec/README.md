# DrasiLib Computation Graph specification

This folder holds the formal specification of DrasiLib's Computation Graph,
written in [Quint](https://github.com/quint-co/quint). Its purpose is to be
the single source of truth for the graph:

- what the graph may contain;
- how its components, resources, ports and connections behave;
- how the graph moves from one desired state to the next;
- how data and transactions flow through it and how it recovers from
  failures;
- how components declare what they can do.

Each rule is a named property. A model checker verifies every property in
every reachable state of bounded instances, and the goal is to prove each one
for graphs of every size. Code follows the specification: where an accepted
model and the code disagree, the code is changed, or the model is changed
first, by review.

The specification covers part of that scope today, and its ten models
are accepted as the definition of what they cover; [Status](#status) gives
the details.
[AGENTS.md](AGENTS.md) adds the rules coding agents follow here and changes
nothing in this file.

## Contents

- [Why the specification exists](#why-the-specification-exists)
- [Goals](#goals)
- [What the specification defines](#what-the-specification-defines)
- [Authority](#authority)
- [How a model is built](#how-a-model-is-built)
- [From checks to proofs](#from-checks-to-proofs)
- [Status](#status)
- [Models](#models)
- [Rules, decisions and background](#rules-decisions-and-background)
- [Running the checks](#running-the-checks)
- [Checking the code against a model](#checking-the-code-against-a-model)
- [Contributing](#contributing)

## Why the specification exists

Three areas of the Computation Graph are concurrent and stateful, and hard to
get right through tests and review alone:

- the lifecycle of the graph and its members, including changes to the graph
  while it runs;
- the flow of data between components, through their ports;
- recovery from failures and process restarts.

Their rules are spread across code and prose: the maintainers guide, trait
documentation and the backlog hold hundreds of "must" and "never"
statements. A large share of the graph's defects have come from these areas,
mostly from interleavings that tests seldom reach. A fix is checked only
against the cases its author thought of, and fix after fix in the same areas
makes code fragile and hard to reason about.

A formal specification replaces those rules with one precise definition that
a tool checks exhaustively. With it:

- a design is settled, and candidate fixes are compared, before code is
  written;
- a defect is reproduced in the specification before it is fixed, which shows
  whether the design or the code is wrong;
- people and agents work from the same definition, and a change to it is
  reviewed like code.

## Goals

1. **One source of truth.** The specification defines everything listed
   under [What the specification defines](#what-the-specification-defines).
   Other documents explain it, document its formats or teach its use.
2. **Precise.** Each rule is a named property, and a comment states it in
   plain words.
3. **Checked.** Every property is checked in every reachable state of bounded
   instances, and has a witness showing that it is not vacuous.
4. **Proved.** Every property is proved for every size of graph, beyond the
   bounds of the checks.
5. **Faithful.** Tests show that the code behaves as the specification says,
   so that the two cannot drift apart unnoticed.
6. **Self-contained.** It uses only DrasiLib's own traits, types and schemas
   (see [Scope](#scope)).
7. **Approachable.** People and agents can read, run and change it by
   following this file.

## What the specification defines

The specification is complete when it defines everything in this section.
[Status](#status) shows what the models cover today.

### Scope

The specification describes the Computation Graph using only DrasiLib's own
traits, types and schemas, together with the drasi-core, drasi-core-types
and drasi-contracts interfaces that DrasiLib depends on.

A component appears as an abstract implementation of its role's trait. It may
do anything the trait's contract permits, and fail in any way the graph must
survive, such as returning an error, panicking or hanging. No plugin, Host SDK
or plugin ABI behavior is specified: a plugin conforms by honoring its role's
contract.

### The graph and its schema

What the graph may contain, and when a definition of it is valid:

- **Components:**
  - an identity, a role, a kind (`<publisher>.<role>/<name>`), ports and a
    specification;
  - construction generations and operation epochs.
- **Resources:** what components use, and the resources each depends on.
- **Ports:** a component's inputs and outputs, each with a name and a kind,
  and what an OUT port says about its records.
- **Connections:** each joins an input port of one component, the
  subscriber, to an output port of another, the producer. A connection has
  no parts of its own: the records are in the buffer of the OUT port
  ([Data flow](#data-flow)).
- **Validity:**
  - what is refused before anything is built: a fault of the entry that a
    change applies, and a cycle of connections;
  - what is never refused and makes a component wait: a part that is absent
    or that does not fit;
  - a removal, which is never refused.

### Roles

- **Component roles** (`ComponentRole`): source, bootstrap provider,
  continuous model, reaction and service. A Continuous Query is one kind of
  continuous model. Whatever a query does, any continuous model can do, so
  queries have no behavior of their own here.
- **Resource roles** (`ResourceRole`): state store, secret store and identity
  provider.
- **Contracts:** what each role's trait requires and permits, through the six
  lifecycle hooks every component implements and the role's processing
  calls.

### Capabilities and declarations

How a component states what it provides and requires:

- its description (`ComponentDescription`);
- its ports, and what it needs with its settings (`Component::ports`, `Need`);
- what a change of its settings loses (`Component::loses`, `Loss`);
- its capabilities: the closed capability set and its laws, a kind's four
  lists, and fingerprints and change marks
  ([capabilities](../../docs/reference/capabilities.md)).

How the graph checks these before it builds or starts anything: a slot
against the resource bound to it, and a component against its scope. No
capability is claimed or required at a port: an input is matched to an
output by the name and the kind of the port only. A graph logs none of the
data that flows or all of it ([Data flow](#data-flow)), so no guarantee is
worked out along a path.

### Lifecycle

The states, transitions and obligations of each of the following:

- **The graph** (`GraphState`), its change status, and the list of what
  needs fixing.
- **Components:**
  - one state for each component (`LifecycleState`), which DrasiLib keeps in
    two fields (`RealizationState`, `ComponentLifecycle`), with health and
    failures beside it;
  - the six hooks (`initialize`, `start`, `pause`, `resume`, `stop`,
    `dispose`) and their contracts;
  - what a component depends on, and what it waits for;
  - retirement, with its `DisposeReason` and `StateIntent`.
- **Resources** (`ResourceRealization`).
- **Connections** (`BindingState`, `DataAvailability`).

### Changing the graph

- **Desired and current state:**
  - The desired state is what the configuration owner has accepted; the
    current state is what the graph observes.
  - A configuration change splits each state into keyed records and compares
    them, so that applying the difference between two states to the first
    gives the second.
- **Preview:** a change (`DesiredMutation`) is previewed against the current
  state. The preview is either a plan of what is created, updated, replaced,
  restarted and removed, or the reason the change is refused.
- **Reconciliation:** under its reservation, the graph:
  - rechecks the preview;
  - drains and stops what changes;
  - commits;
  - creates, connects and starts;
  - reports.
- **Updates:** the plan of an update is what it loses (`Loss`: nothing, the
  object or the data). With nothing lost the object takes its new settings.
  Otherwise the component gets a new object.
- **Removal and directives:**
  - a removal is never refused: what reads a removed component finishes
    its output and waits;
  - one-time directives replace, restart or erase a component.
- **Convergence:** acceptance comes before realization, retryable failures
  are retried, and the graph reaches the desired state or reports why it
  cannot.

### Data flow

- One buffer for each OUT port of a component, with a position for each
  reader, and the join that puts the records of several IN ports in order.
- What a record holds: the schema and the transforms of a port, the two
  times of a record, and the chain in its id.
- What a reader does when its sender stops, fails or waits.
- A sender that never waits for a reader, and a reader that loses its place
  at a full buffer and is in error; what a sender and the graph can find
  out about a reader; and a buffer whose size its component changes.
- The switch of the flow: start, stop, and drain and then stop.
- The flow with the states of the components: which state lets data flow,
  and what a stop, a removal and a new object of a component do to the data.
- How a component that is not a source starts: empty, from its senders or
  from a bootstrap provider.
- A graph that logs none of the data that flows, and a graph that logs all
  of it.

### Transactions

- One step of a component is one transaction: the record that it read, the
  change of its state and the records that it sends.
- **Source transactions:** the changes of one transaction of a source's
  outside system, within limits (`SourceTransactionLimits`).
- **Participation:** how a component declares that it takes part, and what
  holds across failures.

### Recovery

- A component that fails and comes back, and a component that restarts
  completely.
- A restart of the process, for a graph that logs none of its data and for
  one that logs all of it.
- Resets, and the loss of a store.

## Authority

A model is **accepted** when two conditions hold:

- its properties have been reviewed as the rules for what it covers;
- each of its behavior switches states its specified value.

An accepted model is the definition of what it covers: its properties are the
rules, and its specified behavior is how the graph keeps them. Until it is
accepted, a model is evidence about the design: its checks show what the code
and the candidate designs do.

The other documents do not define this behavior:

- the maintainers guide explains how the code implements it;
- the technical reference documents the formats and settings that express it;
- the developer guide teaches its use.

For an area that no accepted model covers yet, the maintainers guide and the
technical reference remain the description of intended behavior.

Where an accepted model covers an area:

- **Code that disagrees with it has a defect.** A check reproduces the
  divergence, and the backlog
  ([remaining work](../docs/computation-graph-remaining-work.md)) records it.
  If the specification is wrong instead, change it first.
- **A document that disagrees with it** is corrected in the same change.
- **A behavior change** follows [Contributing](#contributing): the model
  first, then the code, reviewed together.

## How a model is built

- **Files:**
  - One `.qnt` file per mechanism. Its main module has the file's name.
  - The file starts with the license header, then a comment that states what
    the model covers, the DrasiLib symbols and files it describes, what it
    abstracts away, and its bounds.
- **State and actions:**
  - The actions describe the mechanism the graph uses.
  - They also describe the environment: components, hooks and stores may do
    anything their contracts permit, such as succeed, fail, hang until
    cancelled, or face a process restart at any point.
  - Nondeterminism (`nondet`, `any`) expresses this freedom.
- **Properties:**
  - A safety property is a `val` invariant.
  - A liveness property is a `temporal` property with explicit fairness:
    `weakFair(action, (vars)) implies eventually(goal)`.
  - Fairness is given only to the steps that the graph, DrasiLib or a
    component takes by itself (`ownStep` in each model). A request, a
    failure, a command and a crash are never fair steps: nothing says that
    they happen. Every model that has steps states in this way that things
    finish: a stop returns, a removal ends, a change of a host ends, the
    graph comes to rest, and a wait ends once its cause is fixed. These
    checks take every hook to return.
  - TLC, as Quint runs it, does not report deadlocks, so a progress property
    can also be an invariant over quiescent states: when nothing more can
    happen, the goal holds.
- **Behavior switches:** a switch is a `const` of the main module. Its
  comment states the specified value, and what each other value is:
  - the code's current behavior, where it diverges;
  - a past behavior that a commit fixed;
  - a candidate under comparison.
- **Instances:**
  - Instances at the end of the file fix the constants that TLC checks.
  - Every property holds in the instances of the specified behavior.
  - The instances of other values show what goes wrong.
  - Quint gives the whole file to the checker as one text, and a file with
    many instances does not compile (`RangeError: Invalid string length`).
    So `check.py` gives each run a copy of every model in which only the
    instance that the run checks is left, and the number of instances of a
    file has no limit there. `quint verify` by hand on a large file can
    still fail in that way.
- **Checks:** each check is a comment line, optionally followed by
  `-- note`:

  ```text
  // check: <instance> <invariant|temporal> <property> <holds|violated>
  ```

  Use `violated` only for:

  - **A reproduced defect:** a defect that an instance reproduces. The note
    names the backlog entry or the fixing commit.
  - **A finding:** a suspected defect that a model found and that has no
    backlog entry yet. The note starts with `FINDING:` and says what happens.
    Once the defect is recorded or fixed, the note names the entry or the
    commit instead.
  - **A witness:** a property that states the absence of a situation, so its
    violation shows the model reaches that situation. Every property that
    holds has a witness, so that a passing check is not vacuous.
- **Random runs:** an example graph that is too large for the checker
  declares long random runs on a comment line, which `simulate.py` makes:

  ```text
  // run: <instance> <property> <holds|violated> <runs> <steps>
  ```

  A random run that holds says less than a check: a run that was not tried
  can still break the property. Use such a line beside the checks of smaller
  graphs, never in their place.
- **Names:**
  - Use DrasiLib's names for types, enum variants, trait methods and
    controller operations, and the terms of the
    [glossary](../../docs/glossary.md).
  - Write "reaction" for the output role, "subscriber" for the receiver of a
    connection, and "continuous model" for the role a Continuous Query has.
  - `mcg` and `lcg` keep the words of their rules: a sender is the producer
    of a connection, and a reader is its subscriber. Their headers say so.
    A rule of `graph_flow` keeps the words of the model that it speaks of.
- **Bounds:** keep each check under a minute, and preferably to seconds. A
  whole-run check (`temporal`) needs far more time than an invariant: put it
  on an instance of two components or on a small instance of its own, and
  keep it to minutes.

## From checks to proofs

| Level | Tool | What it shows |
|---|---|---|
| Typechecked | `quint typecheck` | The model is well formed |
| Simulated | `quint run` | Random executions keep the property |
| Checked | TLC, through `quint verify --backend=tlc` | Every reachable state of an instance keeps it |
| Proved | Lean, through Quint's Veil backend (`quint verify --backend veil --proofs`) | Every reachable state keeps it, for every value of the constants, and so for every size of graph |

A check covers only its instance's sizes. A proof covers all of them, and is
usually built on an inductive invariant: a property that holds initially and
that every step keeps. A proof counts only if it relies on nothing but Lean's
standard axioms.

Proofs show that the specification is right; conformance tests show that the
code matches it. A conformance test either drives DrasiLib through executions
the specification generates and compares each step, or checks executions
recorded from DrasiLib against the specification.

## Status

- **The models:** ten, and they state one design. None has a behavior
  switch. DrasiLib follows them, and differs from them in places: the header
  of each lists its rules, the code that follows them and where DrasiLib
  differs today.
- **Accepted models:** all ten.
  - `component_state`, `graph_topology` and `dependency_wait` are the models
    of the plumbing: the state of a component, the parts of a graph and
    what can connect to what, and what a component waits for before it can
    be built or started. They were accepted on 2026-12-19, and later
    decisions have changed them (`rules/decisions.md`). They have no data on
    their connections.
    In `graph_topology` the rules of the ports and of the cycle are
    DrasiLib's own, read from its code. What a component needs is stated
    there as claims, and the code asks the type of the component for it
    (the header says how the two map).
  - `mcg` and `lcg`, accepted on 2026-12-28, are the models of the data flow
    and of how a component starts: `mcg` for a graph that logs none of the
    data that flows, and `lcg` for a graph that logs all of it. They were
    written from the rules of that design, which their headers list, and
    not from the code. Since 2026-12-29 a sender never waits for a reader,
    and in a logged graph a push or a reduce that would drop a record that
    the store does not have waits for the store. Since 2026-12-31 a sender
    that leaves the graph for good holds no reader back.
  - `graph_flow`, `graph_flow_logged` and `unit_flow`, accepted on
    2026-12-29, are the joins: models that import two others whole and
    check that their rules hold together. `graph_flow` has the states of
    `component_state` and the flow of `mcg` on a graph that changes while
    data flows. `graph_flow_logged` has the states and the flow of `lcg`,
    with a crash. `unit_flow` has a change of a host (`unit_change`) and
    the flow of `mcg`. Each header lists the rules that the join adds (G1
    to G10, LG1 to LG6, UF1 to UF6).
  - `drasilib_unit` and `unit_change`, accepted on 2026-12-29, were written
    from the rules of DrasiLib as a unit: what a host can expect when it
    uses DrasiLib as a black box. DrasiLib has what they state: changes that
    are best effort or all-or-nothing, a node with a place for a second
    object, and objects that the host supplies. The header of `drasilib_unit`
    lists where it still differs. Every all-or-nothing change has a time
    limit and the host can withdraw it, so no finding is open in them. For
    them, `component_state` has one more reason for Pending: a node that
    waits for its change.
    `dependency_wait` does not have such a node yet: its rule W2 says that
    a component is Pending exactly when a finding holds its build, and that
    rule must be stated again before it can. Since 2026-12-31 the table of
    `component_state` has the direct change from Stopped or Blocked to
    Failed. A component at rest takes it when its object refuses a new
    setting (`drasilib_unit`), and when its damaged object comes back as a
    change is put back (`unit_change`). `component_state` has no step that
    makes it, and `unit_change` has only the second case.
- **Example graphs:** `tutorial_graphs.qnt` is not a model of its own. It
  holds graphs of `graph_flow` that are taken from the tutorials of Drasi
  Server: the small ones are checked, and the large ones have long random
  runs (`simulate.py`).
- **The plumbing and the flow:** the two agree, and `graph_flow` checks them
  together (`graph_flow_logged` for a graph that logs its data).
  - Data flows through a component only while it is Running and its switch
    is on.
  - What a producer does never changes the state of its subscribers. A
    subscriber whose producer is not built, has stopped or has failed stays
    as it is, and can be Running before its producer is. It waits for its
    data by the rules of the flow, and goes on by itself when the producer
    is back.
  - Only a producer that leaves the graph changes its subscribers, in the way
    that the request for the change says. With drain-then-stop the producer
    finishes its work first, and then each of them finishes its work and is
    Blocked. A component with several producers that are removed runs on until
    the last of them has finished. Meanwhile no component gets a new object and
    none is added. With stop the producer and its subscribers stop at once.
  - A component that runs and gets no data has a cause that the graph can
    name: a component before it that does not run, or whose switch is off.
- **The code:** DrasiLib follows all of them.
  - The flow core (`graph-flow/`) follows `mcg` and `lcg`, and their joins
    with the states and with a change of a host: `graph_flow`,
    `graph_flow_logged` and `unit_flow`. It has no clock and no task.
  - The runner (`graph-runner/`) runs the components on that flow. It has the
    clock, the stores, the log of a logged graph, and what the models leave
    out of a record: its schema, its transforms and its id.
  - The compiler of a definition (`lib/src/definition/`) and the check of the
    graph (`lib/src/graph/engine/validation.rs`) follow `graph_topology`.
  - The controller of the graph (`lib/src/graph/engine/controller/`) follows
    `component_state`, `dependency_wait` and `unit_change`.
  - The management of DrasiLib (`lib/src/management/`) follows
    `drasilib_unit`.

  The differences that are known are in the headers, each with its place in
  the code, and with a test where one shows it. Faults of the code in rare
  cases are not in these lists.
- **Proofs:** no property is proved yet, and the proof tooling is not set up
  in this repository.
- **Conformance:** two checks compare the code with `component_state.qnt`, and
  runs of six other models are replayed on the code.
  - The states, the transitions and the states of each hook in
    `src/graph/component/lifecycle/model.rs` are compared with the model's
    text by the tests of that module.
  - `conformance.py` judges every change of a component's published state
    that the tests of `drasi-lib` and of the test graph make, with the random
    runs of the test graph
    ([Checking the code against a model](#checking-the-code-against-a-model)).
    It passes with no known difference: `lifecycle_differences.tsv` is
    empty, so every change of a published state that the tests make is in
    the model's table. The check does not show that the code takes the
    model's path: a retry of a failed creation goes through Disposing and
    Pending, and a retry of a started component goes through Stopped, where
    the model goes to Creating and to Starting directly. A change drains a
    component through Quiescing and Quiesced before it calls its `stop`, where
    the model goes to Stopping directly (the header of `component_state.qnt`
    says how the two map). It judges each
    change on its own, so it does not show that a subscriber stays as it is
    when its producer stops.
  - Runs of `mcg.qnt`, `lcg.qnt`, `graph_flow.qnt`, `graph_flow_logged.qnt` and
    `unit_flow.qnt` are replayed on the flow core by the tests of `graph-flow/`
    (`tests/flow/replay.rs`), and runs of `drasilib_unit.qnt` on DrasiLib,
    through its public API, by `lib/tests/management/unit_replay.rs`, which
    names each kind of step that it leaves out and each known difference. No
    run of `graph_topology.qnt`, `dependency_wait.qnt` or `unit_change.qnt` is
    replayed. CI runs neither `check.py` nor `conformance.py`.

What the models cover in each area:

| Area | Covered by the models | Not yet covered |
|---|---|---|
| The graph and its schema | The parts of a graph (components with roles, ports, connections, resources and slots), which ports a role has, what can connect to what, the absence of a cycle, what a change of the graph may do and what the graph reports about a definition: the faults that refuse an entry (a kind that is not known is one, and so is a kind whose plugin is not installed when the entry is added or updated), and the findings that make a component wait (a plugin that goes away after its entry was accepted is one) (`graph_topology`); what a cycle would do to the flow (`graph_flow`) | Bootstrap pairing, isolation groups, names and IDs, the other findings of a component whose plugin is missing, the format of a graph definition and the place of a fault in its text |
| Roles | Sources, components that take input and reactions, as far as the flow needs them (`mcg`, `lcg`) | Services, bootstrap providers, resource roles, and each role's contract as a whole |
| Capabilities and declarations | A part of the capability set, a kind's four lists, the law, and the match of a slot and of a scope, with a small catalogue of kinds (`graph_topology`) | Descriptions and their relational facts, what an OUT port says about its records, the rest of the capability set, a declaration that follows the bound resources, fingerprints |
| Lifecycle | One state for each component, with the hooks and the requests that are valid in each state, what a component depends on, a producer or a resource that goes away, retries, the graph's change status and, apart from it, the list of what needs fixing when a component does not run (`component_state`); that design on a graph definition, where a component with a finding that holds its build is Pending, a component with a finding that holds its start is Blocked, and the list of what needs fixing names the problem that the finding names (`dependency_wait`); those states while data flows (`graph_flow`) | The graph's state (`GraphState`), health and readiness, the lifecycle of resources and connections, updates in place, shutdown order, and the findings of a definition at a node that waits for its change (`dependency_wait` leaves out the two requests that make such a node) |
| Changing the graph | What a change of the graph may do and what it is refused for (`graph_topology`); DrasiLib as a unit: the instance, a change as a definition with its revision and journal entry, best effort and all-or-nothing with a put-back, the staged object of a node, supplied objects, snapshots and the export (`drasilib_unit`), and those changes carried out on the components of `component_state` (`unit_change`); components that are added, stopped, removed, added again and replaced, and that fail, while data flows (`graph_flow`), and the same in a graph that logs its data, with a crash (`graph_flow_logged`); a change of a host, with its switch to a staged object, its update in place and its put-back, while data flows (`unit_flow`) | The steps by which the graph carries out a change and their order, a change of a host while data flows in a graph that logs its data, the time limit of a change as a length of time, the directives of a definition request, a shutdown that does not complete, a connection that changes apart from its subscriber, the preview of what a removal throws away, the configuration change and its comparison, how an update is planned, resource and subscription mutations, renames and rebinds |
| Data flow | The flow of change data between the components of one graph: one buffer for each OUT port with a position for each reader, the join that puts the records of several inputs of a component in order, one rule for a reader whose sender stops, fails or waits, a sender that never waits for a reader, a reader that loses its place at a full buffer and is in error until a person starts it, what a sender and the graph can find out about a reader, a buffer whose size its component changes, a component that fails and goes on from where it was, the three ways to start, the complete restart and the switch of the flow, for a graph that logs none of its data (`mcg`) and for one that logs all of it (`lcg`); and that flow with the states of the components, for a graph that logs none of its data (`graph_flow`) and for one that logs all of it (`graph_flow_logged`) | What a record holds (schemas, transforms and the chain in its id), delayed work, and lengths of time |
| Transactions | One step of a component as one transaction: the record that it read, the change of its state and the records that it sends are kept together or not at all (`mcg`, `lcg`) | The changes of one transaction of a source's outside system as one unit, a transaction above the limits of a source, a delivery by a reaction that is one write with its confirmation, a write that the store neither confirms nor refuses, and how a component declares that it takes part |
| Recovery | A restart of the process of a graph that logs none of its data, after which every component starts again by its way (`mcg`); a crash at any moment of a graph that logs its data, after which the whole graph is as its store has it, and the two edges that wait for that store (`lcg`) | What a source reads again from its outside system, what the outside system of a reaction gets again, resets, and the loss of a store |

## Models

Every model states the design. Where DrasiLib does something else, the header
of the model says so.

| Model | Area | What it covers | Defects it reproduces |
|---|---|---|---|
| `component_state.qnt` | Lifecycle | The twelve states of a component, its transitions, the hooks and requests valid in each state, dependencies on the presence of its producers and on a resource that one or more components are built with, a producer that is not built, has stopped or has failed, which changes nothing in the state of its subscribers, a change that stops components in one of two ways, drain-then-stop or stop: a producer that is removed finishes its work before its started subscribers finish theirs and are Blocked, one with several producers that are removed after the last of them, and no update or addition comes in between, or it and they stop at once, a resource that the component which did not clean up holds while its other users wait, a connection that does not fit and keeps its subscriber Blocked while its producer runs, a start or stop request that only records whether the component is to run while it is not built or cannot start, which a start of a failed component does too while its producer is not in the graph, a node that waits for its change, which the graph does not build until the change is applied, no start or stop request after a failed creation, a request for what is already so, which is answered and changes nothing, a stop request that replaces a damaged object, the clean-up of a failed creation, the graph's own retries with a limit, a shutdown that calls a failed clean-up once more, saved state that only a removal erases, the graph's change status, which is Changing or Settled and says only whether the graph still has a step of its own to take, and what needs fixing, as a list and not as a status: for each component that does not run, the problems at it, a producer of it that is not in the graph or whose removal waits for its clean-up, and a component that holds the resource it waits for, each with a request that is valid in that state and with the components that it holds back, so that a component that is started is in no entry | None; its header lists where DrasiLib differs |
| `graph_topology.qnt` | The graph and its schema, capabilities | The parts of a graph, what can connect to what, and the match of what a part requires against what another provides, by the code's rules for the parts that the design has; what a change of the graph may do and what the graph reports: a connection has no parts of its own, and an input is matched to an output by the name and the kind of the port only; a change is refused only for a fault that the applied entry alone decides, for a kind whose plugin is not installed when the entry is added or updated, or for a cycle that it closes, and never for what another component requires; a plugin that goes away later refuses nothing, and its components wait; a part that is absent or does not fit makes the component that has the requirement wait, with a finding that names the component, the problem, the other part and what it must provide; a removal is never refused; and `validate` gives, without a change, the answer that an apply gives, for one change or for a whole definition | None; its header lists where DrasiLib differs |
| `dependency_wait.qnt` | Lifecycle, the graph and its schema | `component_state`, imported whole, on a graph definition that `graph_topology` judges at every state, on graphs of two and three components with a store or a plugin that goes away, a store with two users and a connection that does not fit; the facts that the lifecycle model takes about a definition are the ones the topology model finds; a component with a finding that holds its build is Pending and never starts; a component with a finding that holds its start is Blocked, and a producer that is in the graph and does not run is no finding; and the list of what needs fixing names the problem that each finding names, with the component that still holds a store in place of the store while its clean-up waits for a person. It has every step of `component_state` apart from the two requests of a change that is applied as a whole, so it has no node that waits for its change | None; its header names the rules that are its own |
| `mcg.qnt` | Data flow | The memory-based computation graph, which logs none of the data that flows. Components with IN ports and OUT ports; one buffer for each OUT port, with a position for each reader; the join of each component, with its window; one step of a component as one transaction; one rule for a reader whose sender stops, fails or waits (the graph tells it the Graph Time, it processes what was logged before, gives back the rest and waits, and so do its own readers); a sender that never waits: at a full buffer the oldest record goes, and a reader that had not processed it has lost its place and is in error until a person starts it, and then it restarts completely; what a sender and the graph can find out about each reader, and the readers that the graph calls slow; a buffer that its component makes larger or smaller, also before a push that would take the place of a reader; a component that comes back after a failure and goes on from where it was; the three ways to start (empty, from its inputs, from a provider), and a complete restart that goes on down the graph; the switch of the flow, with start, stop and drain; and a restart of the process, after which every component starts again | None; its header lists where DrasiLib differs |
| `lcg.qnt` | Data flow, recovery | The logged computation graph, which logs all of the data that flows. The rules of a component, as the same text as in `mcg.qnt`, with one line of writes that takes every step of every component whole and in order; a store that may be a stated number of steps behind the graph; a source that answers "accepted" only for what the store has, and a reaction that is given only what the store has; a push or a reduce that waits for the store before it drops a record that the store does not have; and a crash at any moment, after which the graph is as the store has it | None; its header lists where DrasiLib differs |
| `graph_flow.qnt` | Lifecycle, data flow, changing the graph | `component_state` and `mcg`, both imported whole, on one graph of two to four components. The components are added, built and started in any order, stopped, paused, restarted, removed, added again and replaced, and they fail; a resource goes away and comes back; the graph shuts down; and the user switches the flow of a component, all while data flows. Data flows only through a component that is Running with its switch on; a sender that does not run changes nothing in the state of its readers, which wait and go on by themselves; a stop with a drain is the drain of the flow, and `stop` returns when it is over, and a stop by a change that says stop ends the processing at once; a component that leaves the graph has no position; with drain-then-stop it finishes its work and its readers finish its output, and from its end on it holds no reader back, and neither does a reader of it that has stopped because of that, and with stop it and its readers stop at once and a reader keeps its place at its other senders; a new object that the graph builds begins again, and its readers restart completely; a component that does not load from its inputs takes its place on them only when each of its senders has an object, so the first object of a sender restarts no reader; every wait has a cause that the graph names; a component that is in error in the flow is Failed with a failure that the graph does not retry, and a start request of the user ends the error; and only a graph with a cycle never gets its starting data. Every property of `component_state` and every shared rule of `mcg` holds on the joined steps | None; its header lists the ten rules of the join |
| `drasilib_unit.qnt` | Changing the graph, lifecycle | DrasiLib as a unit, as a host sees it. One instance that is built, started, stopped and shut down, and built again by a new process; a change as a definition that is refused whole or stored in one step with a revision and a journal entry; a change carried out as best effort or as all-or-nothing, with a put-back of the previous configuration when a part fails, when its time limit passes or when the host withdraws it; the preparation of an all-or-nothing change, which changes nothing in the running graph: a component that is not built yet stays as it is, and the graph builds it from the settings from before the change; a component that could not be built, for which a start is refused and only a retry is the way out, and which a put-back builds again when the change had built it; a removal that failed, which waits for a retry also when a part that the component was built with leaves, which holds that part, and whose data a shutdown erases; an update that fails; the active and the staged object of a node; objects that the host supplies, and the point from which the instance stops keeping its configuration; configuration snapshots and the export; the change status and the list of what needs fixing | None; its header lists where DrasiLib differs |
| `unit_change.qnt` | Changing the graph, lifecycle | `component_state`, imported whole, with the definitions of `drasilib_unit` carried out on its components: additions, removals, updates in place, the switch from the active object of a node to its staged object, and an all-or-nothing change with its put-back, whose new components wait for the change with their staged objects and whose removals are last. Each definition says how its change stops components, a put-back stops in the way of its change, and all removals that are due are one request. While a component works for a removal, no switch of it or of a component before it begins, and none is added before it; a switch that has begun goes on, and a component after it finishes only after that. A component that could not be built before an all-or-nothing change is built when the change is applied, and is built again with its settings from before when the change is put back after that. The preparation of an all-or-nothing change is isolated from the running graph: a component that the graph builds meanwhile gets the settings from before the change. An open change keeps the object that a switch replaced, a damaged one too, and a damaged object that comes back at a put-back leaves its component Failed. Each step is a step of `component_state`, the switch, or a step that changes no component, every change of a state is in the table of `component_state`, and every property of `component_state` holds with the switch, apart from the one that says that no step of that model alone makes a component at rest Failed | None; its header lists what it adds to `component_state` |
| `graph_flow_logged.qnt` | Lifecycle, data flow, recovery, changing the graph | `component_state` and `lcg`, both imported whole, on one graph of two or three components that are added, stopped, removed, added again and replaced, and that fail, while data flows and is logged, with a crash at any moment. The flow follows the states as in `graph_flow`, and each change of the flow that follows a state goes onto the line of writes; a new object of a component that stayed in the graph goes on from what the graph kept for it; only a removal erases that; after a crash every component is built again and the data is as the store has it; and a component that is in error is Failed as in `graph_flow`, and is in error still after a crash | None; its header lists the six rules of the join |
| `unit_flow.qnt` | Changing the graph, lifecycle, data flow | `unit_change` and `mcg` on one graph of two to four components, while a host gives a definition as best effort or as all-or-nothing and data flows. A definition gives components other settings, and in some examples it adds or removes a component, also when two or three definitions follow one another: nothing that a removed component has still to process or to send is lost. The flow follows the states as in `graph_flow`; at a switch to a new object a component keeps its data or begins again, as it answered when it was asked what the change loses, and a switch back follows the same answer; a component that keeps its data processes each record exactly once, also when the change stops it at once; a staged object takes no part in the flow; an update on the same object changes nothing in the flow; and a component that is in error in the flow is Failed, until it begins again with a new object | None; its header lists the six rules of the join |
| `tutorial_graphs.qnt` | Lifecycle, data flow | Not a model: eight graphs of `graph_flow` from the tutorials of Drasi Server, from two components to the largest tutorial graph. The graphs of up to four components are checked (the one of four components with one change of its source); the larger ones, and that graph with two changes, have long random runs | None |

## Rules, decisions and background

The models and their checks are the specification. Three folders beside them
say the same design in words, why it is so, and what was learned on the way.

- **`rules/`** holds the design in words.
  - `computation-graph.md` is the design on one page: the rules of the
    plumbing, of the data flow and of the two together. Each rule has an id
    (`P1`, `S1`, `G9`), and the header of each model that holds them lists
    its rules by those ids.
  - `drasilib-as-a-unit.md` has the rules of DrasiLib as a host sees it,
    which `drasilib_unit.qnt` and `unit_change.qnt` hold.
  - `decisions.md` is the record of the decisions behind the rules, in the
    words of the owner of the design and with their dates, and of what was
    replaced. Its quotes keep the owner's typing, so the typos check leaves
    the file out.
  - `rules-and-checks.md` says which checks test each rule. `rules.py`
    writes it: do not change it by hand.
  - `component-states.svg` is the picture of the states of a component and
    of every change of state, and `component.svg` is the picture of the
    inside of a component with the rules of its data. `pictures.py` writes
    both: do not change them by hand. It reads the table `TRANSITIONS` of
    `component_state.qnt` and the ids of the rules page, and it fails when
    the state picture and the table differ or when a picture names a rule
    that the page does not have.
- **`mutants/`** holds the broken-rule tests, one list for each model. A
  test replaces one piece of text in a copy of a model, so that the copy
  breaks one rule, and names the check that must then fail. `mutants.py`
  runs a list. A test whose check still holds shows a rule that no check
  tests.
- **`background/`** holds dated records, and none of it is a rule:
  - `validation-findings.md`: what the validation of the models found;
  - `tutorial-stories.md`: what the design does in cases from the tutorials
    of Drasi Server, step by step;
  - `known-defects.md`: the known defects of the code, put to the models;
  - `prior-work/`: the research on how other systems do this;
  - `scratch-results/`: the results of runs on scratch models, which
    compared the choices for a decision.

  Claude wrote several of these for the owner of the design: there "I" is
  Claude and "you" is the owner. Some name working files of the time, by
  paths that begin with `research_notes/`, `validation/`, `mcg-lcg/` or
  `fresh-approach/`, and the archive of replaced models: those files are not
  in this repository.
- **`overhaul/`** holds the plan of the code changes that bring DrasiLib to
  the models, and it is not a rule either:
  - `plan.md`: the scope, how the agents work, how the machine is watched,
    how the models guide the code and judge it, and the stages with their
    steps. It lists only the work that is not done;
  - `choices.md`: each choice that the primary agent made where the rules
    were silent, for the owner's review;
  - `call-sites.md`: what the code reads like after the overhaul, by
    examples: a component, its test, a host, a graph definition in YAML, and
    the contract as signatures. A proposal until the owner has reviewed it;
  - `status.md`: where the work stands, overwritten by the primary agent;
  - `timed.py`: runs a build, a test run or a model check, and logs its wall
    time and its processor time, with a warning when the run waited more than
    it worked or took twice its usual time;
  - `rule_tests.py`: lists which rules have a test in the code that is named
    after them (`--check` fails when a rule in scope has none).
  - `page_examples.py`: checks that each example of section 1 of
    `call-sites.md` is the text of a test of the component contract
    (`--check` fails on a difference).

The rules page and the headers of the models must agree. When a rule
changes, the page, the header and the checks change together, and
`rules.py` fails when they do not.

## Running the checks

Requirements:

- Quint 0.35.0: `npm install -g @informalsystems/quint@0.35.0`.
- A JDK 17 or later, for TLC.

From the repository root:

```sh
python3 lib/spec/check.py                               # typecheck every model and run every check
python3 lib/spec/check.py --list                        # list the checks
python3 lib/spec/check.py --list | grep FINDING         # list the suspected defects the models found
python3 lib/spec/check.py --filter mcg.qnt --verbose    # run some checks and show any failure's output
python3 lib/spec/check.py --progress                    # also print a line when each run of the checker ends
python3 lib/spec/simulate.py                            # make the random runs that the models declare
python3 lib/spec/rules.py --check                       # compare the rules page with the models; runs no checker
python3 lib/spec/rules.py                               # the same, and write rules/rules-and-checks.md
python3 lib/spec/mutants.py mcg                         # run the broken-rule tests of one model
python3 lib/spec/pictures.py --check                    # compare the two pictures with the state table and the rules page
python3 lib/spec/pictures.py                            # the same, and write the two pictures
```

`make spec` runs the first command. A full run takes about 70 minutes at
its defaults on an 18-core machine (1,388 checks in 570 runs of the checker
on 2026-12-30); `--filter` narrows it to the models a change touches. The
random runs of `simulate.py` take more than an hour: each line has a fixed
seed, and the simulator then uses one thread. The broken-rule tests of one
model take up to two minutes (323 tests in ten lists on 2026-12-30).

How the runner behaves:

- **Pass and fail:** a check passes when TLC's result matches the expectation
  the model declares. A `violated` check that holds means the model no longer
  reproduces what it should, so it fails too.
- **Batching:** TLC checks the invariants that an instance must hold together,
  in one run, and the whole-run checks that it must hold together in a
  second run. TLC does not say which of them it has found violated. For
  invariants `trace.py` evaluates each one on the last state of the trace, in
  seconds, and the others are checked again together. Each whole-run check is
  checked again on its own, and so is each check of a run that ends with an
  error or at the time limit.
- **A violation:** the report shows what each step of the trace changes, and
  which parts of a property such as `allTheRulesHold` the last state breaks.
  `python3 lib/spec/trace.py <instance> <file>` does the same for an output
  that you kept.
- **Isolation:**
  - Each concurrent run uses its own Apalache server port: `--port` sets the
    first, and `--jobs` sets how many runs share the machine.
  - A run that times out or is interrupted is stopped with the servers it
    started.

To explore a model by hand:

```sh
quint run --main=<instance> --invariant=<property> lib/spec/<model>.qnt                    # random simulation; no JDK needed
quint verify --backend=tlc --main=<instance> --invariant=<property> lib/spec/<model>.qnt    # exhaustive
quint -r lib/spec/<model>.qnt::<module>                                                     # REPL
```

When you run `quint verify` by hand:

- run it from a temporary directory, as it writes `_apalache-out` there;
- give each concurrent run its own `--server-endpoint=localhost:<port>`.

## Checking the code against a model

`component_state.qnt` is an accepted model, so DrasiLib's code is checked
against it. With the `test-support` feature, and in DrasiLib's own unit
tests, the graph can record each change of a component's published state
(`record_published` in `src/graph/component/lifecycle/model.rs`, switched on
by the environment variable `DRASI_LIFECYCLE_TRANSITIONS`, which names the
file to append to).

From the repository root:

```sh
python3 lib/spec/conformance.py                              # run the tests of drasi-lib and of the test graph with the record on, then judge it
python3 lib/spec/conformance.py --record FILE                # judge a record made earlier
python3 lib/spec/conformance.py --record FILE --partial      # judge a record of some tests only
python3 lib/spec/conformance.py --partial -- -E 'test(name)'  # run and judge some tests only
```

How it judges:

- **Allowed:** a change that `TRANSITIONS` in `component_state.qnt` has.
- **Known difference:** a change that `lifecycle_differences.tsv` lists. Each
  line is a defect of the code against the model, with the step of the work
  that removes it.
- **Fail:** any other change; a line of the list whose change the model has;
  and, unless `--partial` is given, a line whose change no test makes any
  more. The list only gets shorter.

What it does not show:

- It sees what a reader of the graph sees. Several steps of the controller
  between two publications show as one change.
- It checks each change on its own. It does not check that a state is the
  right one for the graph around it; the properties of the model say that.
  The random runs of the test graph check the rules that a host can see from
  outside (`components/test-graph/tests/random_runs/checks.rs`).
- It covers only what the tests of `drasi-lib` and of the test graph do, with
  its random runs. The script prints the transitions of the model that no test
  makes.

## Contributing

### Reproduce a defect

Reproduce a defect in a modeled area in its model before fixing it:

- If the model allows the behavior, the design is wrong or a property is
  missing.
- If the model forbids it, the code does not do what the model describes.

Compare candidate fixes as behavior switches until one keeps every property,
then change the code.

### Change behavior

1. Change the model: state the new rule as a property, or change the
   mechanism.
2. Check the model, and compare alternatives as behavior switches until one
   keeps every property.
3. Have the change reviewed. For an accepted model, the review settles the
   specified value of each switch the change touches.
4. In the same pull request as the model, change the code, its tests and the
   documents that describe the behavior.

### Add or extend a model

1. Follow [How a model is built](#how-a-model-is-built).
2. Give every new property a witness, and every defect it reproduces a check
   that names the backlog entry or the commit.
3. Add the model to [Models](#models), and update [Status](#status).

### Record a finding

A model that reveals a suspected defect gets a `violated` check with a
`FINDING:` note. Record the defect in the backlog, then change the note to
name the entry.

### Done when

- `quint typecheck` and the checks of every changed model pass (use
  `--filter`). After a change to a property, an instance or `check.py`, every
  check passes.
- After a change to a rule, to a check that names a rule or to the header
  of a model, `python3 lib/spec/rules.py --check` reports that the page and
  the models agree, and every broken-rule test of the changed model fails
  as expected (`python3 lib/spec/mutants.py <model>`).
- After a change to the table `TRANSITIONS` of `component_state.qnt`, or to
  a rule that a picture shows, `python3 lib/spec/pictures.py --check`
  reports that the pictures agree with the model and the rules page.
- The repository's typos check passes on the changed files.
- [Models](#models) and [Status](#status) describe the specification as it
  now is.
- Every finding is recorded in the backlog, or reported to whoever decides
  whether to record it.
