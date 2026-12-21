# DrasiLib Computation Graph specification

This folder holds the formal specification of DrasiLib's Computation Graph,
written in [Quint](https://github.com/quint-co/quint). Its purpose is to be
the single source of truth for the graph:

- what the graph may contain;
- how its components, resources, ports and pipes behave;
- how the graph moves from one desired state to the next;
- how data and transactions flow through it and how it recovers from
  failures;
- how components declare what they can do.

Each rule is a named property. A model checker verifies every property in
every reachable state of bounded instances, and the goal is to prove each one
for graphs of every size. Code follows the specification: where an accepted
model and the code disagree, the code is changed, or the model is changed
first, by review.

The specification covers part of that scope today, and five of its models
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
- [Running the checks](#running-the-checks)
- [Checking the code against a model](#checking-the-code-against-a-model)
- [Contributing](#contributing)

## Why the specification exists

Three areas of the Computation Graph are concurrent and stateful, and hard to
get right through tests and review alone:

- the lifecycle of the graph and its members, including changes to the graph
  while it runs;
- the flow of data between components, through ports, pipes and journals;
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
- **Ports:** a component's inputs and outputs, their formats, and the
  requirements each states of its connections.
- **Connections:**
  - each runs from an output port to an input port, through a pipe;
  - each has a policy (`RelationshipPolicy`): activation coupling, whether
    creation or binding requires it, starting-state settings, replaceability,
    failure propagation, and whether removing an endpoint may orphan it;
  - subscriptions and control links.
- **Pipes:** the bounded, byte-bounded, broadcast, ranked-input, retained,
  QoS-journal and external families, and the capabilities each provides
  (`PipeCapability`).
- **Validity:**
  - what is refused before anything is built: duplicate ports, incompatible
    connections, cycles, and invalid cleanup limits;
  - one producer output feeds at most one input port of a subscriber;
  - which declarations may wait for others to arrive.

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

- its description and declaration (`ComponentDescription`, and a factory's
  `declare`);
- its ports' formats and pipe requirements, and its output progress;
- its recovery contract (`ComponentRecovery`);
- its capabilities: the closed capability set and its laws, a kind's four
  lists, and fingerprints and change marks
  ([capabilities](../../docs/reference/capabilities.md)).

How the graph checks these before it connects or starts anything, and which
recovery guarantees (`RecoveryGuarantee`: acceptance, replay, committed
processing, publication, external effects) it grants along a path.

### Lifecycle

The states, transitions and obligations of each of the following:

- **The graph** (`GraphState`).
- **Components:**
  - creation (`RealizationState`), execution (`ComponentLifecycle`), health
    and failures;
  - the six hooks (`initialize`, `start`, `pause`, `resume`, `stop`,
    `dispose`) and their contracts;
  - retirement, with its `DisposeReason` and `StateIntent`.
- **Resources** (`ResourceRealization`).
- **Connections** (`BindingState`, `DataAvailability`).
- **Ports and pipes:** when they accept, deliver, close and cancel.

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
  - creates, binds and starts, in the order data dependencies require;
  - reports.
- **Updates:** an update is assessed, then applied at a boundary the graph
  sets (`UpdateBoundary`: pause, stop or replace).
- **Removal and directives:**
  - removal follows its `RemovalPolicy` (reject, cascade, orphan or drain);
  - one-time directives replace, restart or erase a component.
- **Convergence:** acceptance comes before realization, retryable failures
  are retried, and the graph reaches the desired state or reports why it
  cannot.

### Data flow

- Order within each producer stream, backpressure, fan-out to several
  subscribers, and when a producer may confirm an output.
- Delivery to reactions, and what `Accepted` and `Handled` completion mean.
- What pausing, stopping, failing, replacing or removing a component does to
  its connections:
  - switching edges off and on, and recording what is skipped meanwhile;
  - catch-up and re-reads;
  - the history a producer keeps for a returning subscriber.
- Journals: retention, subscriber cursors and admission.
- Starting state (bootstrap), and its handover to live changes.

### Transactions

- **Source transactions:**
  - a source frames the changes of one upstream transaction as one envelope,
    within limits (`SourceTransactionLimits`);
  - keeping source transactions whole in a continuous model requires atomic
    publication on a persistent store.
- **The transaction model:** continuous models run as steps of one
  transaction for each input, and the input position and output commit
  together ([transaction model](../../docs/reference/transaction-model.md)).
- **Transactional delivery:** reactions and pipes that deliver and
  acknowledge atomically.
- **Participation:** how a component declares that it takes part, and what
  holds across failures.

### Recovery

- Completion boundaries, from admission to external effects, and a process
  restart at any point.
- Replay of unconfirmed output, fencing after an uncertain commit, and
  exactly-once effects.
- Resets and rebootstrap, and what survives with volatile and with persistent
  stores.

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
  - They also describe the environment: components, hooks, stores and pipes
    may do anything their contracts permit, such as succeed, fail, hang until
    cancelled, or face a process restart at any point.
  - Nondeterminism (`nondet`, `any`) expresses this freedom.
- **Properties:**
  - A safety property is a `val` invariant.
  - A liveness property is a `temporal` property with explicit fairness:
    `weakFair(action, (vars)) implies eventually(goal)`.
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
- **Names:**
  - Use DrasiLib's names for types, enum variants, trait methods and
    controller operations, and the terms of the
    [glossary](../../docs/glossary.md).
  - Write "reaction" for the output role, "subscriber" for the receiver of a
    connection, and "continuous model" for the role a Continuous Query has.
- **Bounds:** keep each check under a minute, and preferably to seconds.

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

- **Accepted models:** `component_state`, `graph_topology`, `data_flow`,
  `changing_graph` and `dependency_wait`, accepted on 2026-12-19, and
  `process_restart`, `starting_state` and `transaction`, accepted on
  2026-12-20. They state a design, and none of them has a behavior switch.
  The code does not follow them yet: the header of each lists where
  DrasiLib differs, and the code is being changed to follow them. In
  `graph_topology` the rules for matching what a part requires against what
  another provides are the code's rules.
- **The accepted models of data:** `process_restart`, `starting_state` and
  `transaction` cover data across a restart of the process, the handover
  from a starting state to the changes after it, and the changes of one
  source transaction kept whole. The code was compared with their rules on
  2026-12-20, and the header of each lists where DrasiLib differs, with what
  was confirmed in the code apart from what was only reported. The largest
  differences: on a pipe that keeps its changes in memory a producer counts
  an output as delivered when the pipe has accepted it, not when its
  subscriber has saved it; a transactional delivery is one write for each
  operation and not for each source transaction; and nothing says whether
  a starting state is exact. No check compares the code with them. Each has
  instances for the weak parts of a path: a pushed source on a pipe that
  keeps its changes in memory, a continuous model whose state does not
  outlive the process, a reaction that confirms what it has only taken, a
  starting state that is not exact for a subscriber that counts, and a
  source that does not give whole transactions. Those instances show the
  loss or the repeat as a witness, because the design promises nothing
  there. One more instance shows a fault that a rule forbids: a source that
  only reads goes on after a transaction above the limit, and a stored
  transaction never reaches the graph.
- **Design models that are not accepted yet:** `drasilib_unit` and
  `unit_change`, written on 2026-12-20 from the rules of DrasiLib as a unit:
  what a host can expect when it uses DrasiLib as a black box. They state a
  design, and neither has a behavior switch. The header of each lists where
  DrasiLib differs: DrasiLib has no all-or-nothing change, and a node holds
  one object. Every all-or-nothing change has a time limit and the host can
  withdraw it, so no finding is open in them. No check compares the code
  with these two models. For them, `component_state` got one more reason
  for Pending on 2026-12-20: a node that waits for its change.
  `dependency_wait` does not have such a node yet: its rule W2 says that a
  component is Pending exactly when a finding holds its build, and that
  rule must be stated again before it can.
- **Models that are not accepted:** the other models were written from the
  code and its documentation. Their properties have not been reviewed as the
  rules, and their behavior switches do not yet state their specified
  values. Where one of them describes what an accepted model replaces
  (`component_lifecycle` and `start_group` against `component_state`), the
  accepted model is the rule.
- **Proofs:** no property is proved yet, and the proof tooling is not set up
  in this repository.
- **Conformance:** two checks compare the code with `component_state.qnt`,
  and no other model is checked against the code yet.
  - The states, the transitions and the states of each hook in
    `src/graph/component/lifecycle/model.rs` are compared with the model's
    text by the tests of that module.
  - `conformance.py` judges every change of a component's published state
    that DrasiLib's tests make
    ([Checking the code against a model](#checking-the-code-against-a-model)).
    It passes with no known difference: `lifecycle_differences.tsv` is
    empty, so every change of a published state that the tests make is in
    the model's table. The check does not show that the code takes the
    model's path: a retry of a failed creation goes through Disposing and
    Pending, and a retry of a started component goes through Stopped, where
    the model goes to Creating and to Starting directly.
  - No test yet replays a run of a model against the code. CI runs neither
    `check.py` nor `conformance.py`.

What the models cover in each area:

| Area | Covered by the models | Not yet covered |
|---|---|---|
| The graph and its schema | The parts of a graph (components with roles, ports, connections and pipes, resources and slots), which ports a role has, what can connect to what, the absence of a cycle, and, as a design, what a change of the graph may do and what the graph reports about a definition: the faults that refuse an entry (a kind that is not known is one, and so is a kind whose plugin is not installed when the entry is added or updated), and the findings that make a component wait (a plugin that goes away after its entry was accepted is one) (`graph_topology`) | Bootstrap pairing, shared `qos` channels, isolation groups, names and IDs, the other findings of a component whose plugin is missing, the format of a graph definition and the place of a fault in its text |
| Roles | Sources, continuous models and reactions, as far as `pipe`, `catch_up` and `recovery_chain` need them; one abstract component in `component_lifecycle` | Services, bootstrap providers, resource roles, and each role's contract as a whole |
| Capabilities and declarations | The recovery guarantees `assess` grants one chain (`recovery_chain`); a part of the capability set, a kind's four lists, the laws, and the match of an input, a slot and a scope, with a small catalogue of kinds; as a design, exactly-once delivery along a whole path, with the limit of a pipe and the way each connection catches up on that path, and the way each connection states that its subscriber catches up, from the ways that its kind lists (`graph_topology`) | Descriptions and their relational facts, port formats, the rest of the capability set, a declaration that follows the bound resources, a requirement other than exactly-once delivery along a whole path, a component on such a path that keeps no state, fingerprints |
| Lifecycle | One component's creation, execution and retirement through the six hooks (`component_lifecycle`); start groups (`start_group`); the design of one state for each component, with what a component depends on, what the loss of a dependency does, retries, the requests that are valid in each state, the graph's change status and, apart from it, the list of what needs fixing when a component does not run (`component_state`); that design with data on every connection, with what a stop that drains must finish and a list of what needs fixing that shows a component that cannot publish (`changing_graph`); that design on a graph definition, where a component with a finding that holds its build is Pending, a component with a finding that holds its start is Blocked, and the list of what needs fixing names the problem that the finding names (`dependency_wait`) | The graph's state (`GraphState`), the lifecycle of resources and connections, updates in place, shutdown order, and the findings of a definition at a node that waits for its change (`dependency_wait` leaves out the two requests that make such a node) |
| Changing the graph | Preview and reconciliation for seven of the fifteen mutations, removal policies, directives, erasure and convergence (`reconciliation`); as a design, components that are started, paused, stopped, replaced and removed and that fail while data flows, on small graphs, with the rebuilds that follow a replacement, and a removal that lets the subscribers that take go first (`changing_graph`); as a design, DrasiLib as a unit: the instance, a change as a definition with its revision and journal entry, best effort and all-or-nothing with a put-back, the staged object of a node, supplied objects, snapshots and the export (`drasilib_unit`), and those changes carried out on the components of `component_state` (`unit_change`) | The time limit of a change as a length of time, the directives of a definition request, a shutdown that does not complete, a connection that changes apart from its subscriber, the preview of what a removal throws away, the configuration change and its comparison, updates, resource and subscription mutations, renames and rebinds |
| Data flow | Bounded pipes, fan-out, confirmation and stops (`pipe`); the QoS journal (`journal`); edge switching, skipped changes, re-reads and catch-up (`catch_up`); as a design, what a connection does while its two ends start, pause, stop and are replaced: when an edge is on, when a producer waits, and how a subscriber is made whole after it missed changes (`data_flow`); a lossless pipe that cuts off a subscriber that holds its producer for longer than a stated limit (`changing_graph`); as a design, a restart of the process at any moment on one source, continuous model and reaction, with pipes that keep their changes in memory or persist them, a change that was taken and not saved, and what the outside system of a reaction gets (`process_restart`), and the handover from a starting state to the changes after it, with a producer that goes on publishing (`starting_state`) | In the design: time (a limit may end at any moment); a restart of the process together with the starts, stops and replacements of one component (`process_restart` has only the restart, and `data_flow` has none); a starting state from a provider that is apart from the source, and for several inputs. Byte-bounded, broadcast, ranked-input, retained and external pipes; order across several inputs |
| Transactions | Atomic publication of a continuous model's output (`recovery_chain`); as a design, the changes of one source transaction as one unit that every connection and every state has whole or not at all, a transaction above the limit for a source that only reads and for one that carries out the writes of its outside system, continuous models as steps of one transaction, and a delivery that is one write with its confirmation (`transaction`) | A step that fails, a write that the store neither confirms nor refuses, how a component declares that it takes part, and the limits of a source transaction as sizes and lengths of time |
| Recovery | Restarts at any point along one source, continuous model and reaction chain (`recovery_chain`); catch-up across restarts (`catch_up`); journal retention (`journal`); as a design, what each part of one chain keeps and loses at a restart, and what the path then promises (`process_restart`) | Several chains, resets and rebootstrap, and the loss of a store |

## Models

| Model | Area | What it covers | Defects it reproduces |
|---|---|---|---|
| `component_lifecycle.qnt` | Lifecycle | One component identity that the controller creates, activates, pauses, resumes, stops and retires, across construction generations and operation epochs; the `ComponentLifecycle` and `RealizationState` transitions against their documented diagrams; one component state derived from that pair, with the pairs and the transitions the model publishes | f6eebd313, CW-200 |
| `component_state.qnt` | Lifecycle | A design, not the code's current behavior: the twelve states of a component, its transitions, the hooks and requests valid in each state, dependencies on producers and on a resource that one or more components are built with, a resource that the component which did not clean up holds while its other users wait, a producer that counts as started only when its start has finished, a connection that does not fit and keeps its subscriber Blocked while its producer runs, a start or stop request that only records whether the component is to run while it is not built or cannot start, a node that waits for its change, which the graph does not build until the change is applied, no start or stop request after a failed creation, a stop request that replaces a damaged object, the clean-up of a failed creation, the graph's own retries with a limit, the graph's change status, which is Changing or Settled and says only whether the graph still has a step of its own to take, and what needs fixing, as a list and not as a status: for each component that does not run, the problems at it, at the components that it waits for and at a component that holds a resource which one of those waits for, each with a request that is valid in that state and with the components that it holds back, so that a component that is started is in no entry | None; its header lists where DrasiLib differs |
| `graph_topology.qnt` | The graph and its schema, capabilities | The parts of a graph, what can connect to what, and the match of what a part requires against what another provides, by the code's rules; and, as a design, what a change of the graph may do and what the graph reports: a change is refused only for a fault that the applied entry alone decides (an input that must deliver each change once through a pipe that can drop a change is one), for a kind whose plugin is not installed when the entry is added or updated, or for a cycle that it closes, and never for what another component requires; a plugin that goes away later refuses nothing, and its components wait; a part that is absent or does not fit makes the component that has the requirement wait, with a finding that names the component, the problem, the other part and what it must provide; an input that must deliver each change once waits while a connection on a path into it can lose a step (its pipe can drop a change, its pipe has a limit and the connection does not catch up by a replay, or the connection does not catch up in full after a stop); every data connection states how its subscriber catches up (a replay, a starting state, a pipe that keeps the changes in memory, a pipe that persists them, or changes only), from the ways that its kind lists; and `validate` gives, without a change, the answer that an apply gives, for one change or for a whole definition | None; its header lists where DrasiLib differs |
| `data_flow.qnt` | Data flow | A design, not the code's current behavior: one producer's changes on the connections to its subscribers while both ends start, pause, stop and are replaced; when an edge is on, when a producer waits, and how a subscriber is made whole | None; its header lists where DrasiLib differs |
| `changing_graph.qnt` | Changing the graph, lifecycle, data flow | A design: `component_state`, imported whole, with the rules of `data_flow` on every connection, on graphs of two and three components that are started, paused, stopped, restarted, replaced and removed and that fail while data flows; the rebuilds that follow the replacement of an object; a stop that drains and finishes only what the component can pass on; a lossless pipe that cuts off a subscriber after a stated limit; a removal that waits for the subscribers that take and throws away what the others had not taken; what needs fixing with the data, where a Running component that cannot publish is in the list and is held by a subscriber whose own wait has a cause, and where Settled means that work that waits can go on only when the list is empty; and the rule that the data is complete when every component runs and no step of the data is possible | None; its header names the rules that are its own |
| `dependency_wait.qnt` | Lifecycle, the graph and its schema | A design: `component_state`, imported whole, on a graph definition that `graph_topology` judges at every state, on graphs of two and three components with a store or a plugin that goes away, a store with two users, a connection that does not fit and a fault on a path; the facts that the lifecycle model takes about a definition are the ones the topology model finds; a component with a finding that holds its build is Pending and never starts; a component with a finding that holds its start is Blocked; and the list of what needs fixing names the problem that each finding names, with the component that still holds a store in place of the store while its clean-up waits for a person. It has every step of `component_state` apart from the two requests of a change that is applied as a whole, so it has no node that waits for its change | None; its header names the rules that are its own |
| `drasilib_unit.qnt` | Changing the graph, lifecycle | A design, not the code's current behavior, and not accepted yet: DrasiLib as a unit, as a host sees it. One instance that is built, started, stopped and shut down, and built again by a new process; a change as a definition that is refused whole or stored in one step with a revision and a journal entry; a change carried out as best effort or as all-or-nothing, with a put-back of the previous configuration when a part fails, when its time limit passes or when the host withdraws it; an update that fails; the active and the staged object of a node; objects that the host supplies, and the point from which the instance stops keeping its configuration; configuration snapshots and the export; the change status and the list of what needs fixing | None; its header lists where DrasiLib differs |
| `unit_change.qnt` | Changing the graph, lifecycle | A design, not accepted yet: `component_state`, imported whole, with the definitions of `drasilib_unit` carried out on its components: additions, removals, updates in place, the switch from the active object of a node to its staged object, and an all-or-nothing change with its put-back, whose new components wait for the change with their staged objects and whose removals are last. Each step is a step of `component_state`, the switch, or a step that changes no component, and every property of `component_state` holds with the switch | None; its header lists what it adds to `component_state` |
| `process_restart.qnt` | Recovery, data flow | A design: one source, one continuous model that keeps state and one reaction, with a restart of the process at any moment. What a restart loses and keeps; one write for the state, the position and the output; an output that is saved before it is published, and that is published again and not computed again until it is confirmed; a saved position that decides what a subscriber takes; a source that reads again, and a source that gets its changes pushed; a reaction that gets each change with an identity that never changes and confirms it when it is delivered, so that its outside system gets each change at least once, and exactly once when it drops repeats; and the weak parts of a path, each with what it does at a restart: a pushed source on a pipe that keeps its changes in memory, a continuous model whose state does not outlive the process, and a reaction that confirms what it has only taken | None; its header says what is known of where DrasiLib differs |
| `starting_state.qnt` | Data flow | A design: one producer that goes on publishing, and one subscriber that takes a starting state and then the changes after it. The cut of a state; a connection that is on before the cut is fixed; parts that are saved, and one write that says that the state is complete and where the subscriber goes on; a state that is not complete and is never used; a subscriber that keeps its state across a restart, and one that takes a starting state after every restart; and a state that is not exact, which a subscriber that counts cannot take | None; its header says what is known of where DrasiLib differs |
| `transaction.qnt` | Transactions | A design: the changes of one transaction of a source's outside system as one unit, through two continuous models and a reaction that writes to a store. A unit that every state has whole or not at all; a transaction above the limit, which the source never splits (a source that only reads its outside system fails and waits for a person, and a source that carries out the writes of that system refuses the transaction there and goes on); continuous models that are steps of one transaction, and two that a pipe joins; a delivery that is one write with its confirmation, and one that delivers first | None; its header says what is known of where DrasiLib differs |
| `start_group.qnt` | Lifecycle | How the controller decides the members of a start group from `RequiresRunning` relationships and readiness requirements, and starts the members it held back | 93ba98c33 |
| `reconciliation.qnt` | Changing the graph | The configuration owner's commit and reconcile, preview rechecks, directives, `RemovalPolicy`, erasure of removed components, reporting and convergence | 5049a017c, 4981c4655, 1a915be7f, 0cde14568, b84395968, CW-35, CW-145, CW-169, CW-198 |
| `pipe.qnt` | Data flow | One producer's output port with a bounded pipe per edge: the pipe contracts, fan-out and confirmation, and the stop of a subscriber or of the whole graph | de09b4d64, f540d68a0, CW-199 |
| `journal.qnt` | Data flow | A durable QoS multicast journal (`QosChannel`): lossless retention, subscriber cursors, rewinds and source admission | 70960b957 |
| `catch_up.qnt` | Data flow, recovery | Catch-up of returning subscribers: edge switching, skip records, re-reads, port-view pins and catch-up from history, with the options for CW-121 | CW-121, CW-122, CW-123, CW-197 |
| `recovery_chain.qnt` | Recovery, transactions | How a producer, a stateful continuous model and a reaction each survive a process restart at any point through their completion boundaries, and the guarantees `assess` grants | 64daa4cd4fe10fd3be176597a927a48db4c5750b (CW-170), 450e67e52, 6f5fa194f, CW-196 |

## Running the checks

Requirements:

- Quint 0.35.0: `npm install -g @informalsystems/quint@0.35.0`.
- A JDK 17 or later, for TLC.

From the repository root:

```sh
python3 lib/spec/check.py                               # typecheck every model and run every check
python3 lib/spec/check.py --list                        # list the checks
python3 lib/spec/check.py --list | grep FINDING         # list the suspected defects the models found
python3 lib/spec/check.py --filter catch_up --verbose   # run some checks and show any failure's output
```

`make spec` runs the first command. A full run takes about 15 minutes with the
default four jobs on a 10-core machine; `--filter` narrows it to the models a
change touches.

How the runner behaves:

- **Pass and fail:** a check passes when TLC's result matches the expectation
  the model declares. A `violated` check that holds means the model no longer
  reproduces what it should, so it fails too.
- **Batching:** TLC checks the invariants that an instance must hold together,
  in one run. When that run finds a violation, the runner checks each of them
  again on its own to tell which.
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
python3 lib/spec/conformance.py                              # run DrasiLib's tests with the record on, then judge it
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
  right one for the graph around it; the properties of the model say that,
  and no test checks them against the code yet.
- It covers only what DrasiLib's tests do. The script prints the transitions
  of the model that no test makes.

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
- The repository's typos check passes on the changed files.
- [Models](#models) and [Status](#status) describe the specification as it
  now is.
- Every finding is recorded in the backlog, or reported to whoever decides
  whether to record it.
