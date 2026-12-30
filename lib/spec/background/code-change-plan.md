# Code change plan: from today's code to the final data-flow model

Started 2026-12-26. It is not complete. Part A, the clean-up of the query, has its steps. Part B, the changes that the final models bring, has no steps yet: its steps come after the call site is agreed.

This file lists the code changes that are still to be made, and their order. It lists only work that is not done: a finished step is deleted from it. Decisions are not kept here. They are in `../rules/decisions.md` (the register). A step that waits for a decision points at the register's line or open issue by its number.

The example: `orders` is a source. `big-orders` and `rush-orders` are queries that read `orders`. `email` is a reaction. `disk` is the state store.

## Short version

### Where the code starts from

- The code is `drasi-core`, branch `main-cg`, at commit `75e23f957`, pushed. It holds the ten design models, the change that makes a missing secret store or identity provider a wait, and the GPU Cluster Lab host without Drasi Server. The working tree holds only `lib/tests/management/larger_graphs_dependants.rs` and its include line: nine tests on hold, five of which state a rule that was replaced on 2026-12-28.
- Ten design models are accepted (the last on 2026-12-29), and they are in `drasi-core/lib/spec`: `component_state.qnt`, `graph_topology.qnt` and `dependency_wait.qnt` for the plumbing, `mcg.qnt` and `lcg.qnt` for the data flow and for how a component starts, `graph_flow.qnt`, `graph_flow_logged.qnt` and `unit_flow.qnt` for the plumbing and the flow together, and `drasilib_unit.qnt` and `unit_change.qnt` for DrasiLib as a unit. The rules are on one page, `../rules/computation-graph.md`, and the header of each model lists its rules.
- Drasi Server is not part of this plan. A search of its clone on 2026-12-26 found none of the names that Part A removes.

### Rules of work

1. The model first, then the call site agreed, then the code (register line 36). No step changes behaviour that a model defines before that model is accepted.
2. Every change is a breaking change. There is no backward compatibility and no migration path.
3. Code and tests are written by Opus subagents: one fresh agent for each step, one writer for each set of files, and a brief that says to run only the tests the change can reach. Claude checks the result against the diff before a step counts as done.
4. A step of Part B is done only when a check that comes from the model passes.
5. Each `AGENTS.md` and `lib/spec/README.md` is kept true in the same change. The documents written for people are not changed.
6. The gates run at the end of a step or a stage: `cargo fmt -- --check`, `make clippy`, `make test`, `make check-code-names`, and the model checks.
7. Nothing is committed or pushed without the owner's word.

### Part A. One query component, built in one way

The rule (register line 49): `drasi.continuous-model/query` is the only component that processes Continuous Queries. A query may be described in more than one way, and every way creates this one component with the same parts around it.

| Step | Change | Can start |
|---|---|---|
| A1 | The definition compiler puts the same parts around every query | After the model is accepted |
| A2 | Every caller of the query form moves to a definition entry | After A1 |
| A3 | The query form and its adapter are deleted | After A2 |
| A4 | The settings field that only the host reads | Not decided. The owner left it as it is for now |
| A5 | The wrapper factory and the "choose a query factory" hooks are deleted. The query is known by its kind | With A3 |
| A6 | The pipeline builder leaves the public API | After A2 |
| A7 | The second query component, used by drasi-lib's unit tests, is deleted and its tests move | The sorting at any time. The moves after A1 |

Two pieces of Part A read code and change nothing, so they do not wait for the model: the sorting of the unit tests (A7) and the sorting of which code only the query form uses (A3).

### Part B. What the final model brings

No steps yet. The table in "Part B in detail" lists each group of register lines and where today's code for it is.

### Work that already waits

Each of these is checked against the final model before any work on it, because the model can overtake it.

- The two prepared commits and the tested, uncommitted changes of the working tree.
- The nine tests of larger graphs in `lib/tests/management/larger_graphs_dependants.rs`.
- The five defect fixes from the review of the Drasi Server port's gap list.
- The fan-in defect in today's engine, the retry-delay change, and `hold_live`.
- Stage 3 of the DrasiLib API work.

## The call site after Part A

Nothing new to learn. These two forms exist today and are the ones that stay. Both write the same definition entry.

In a graph definition:

```yaml
continuousModels:
  big-orders:
    kind: drasi.continuous-model/query
    inputs: [orders]
    config: {query: "MATCH (o:Order) WHERE o.total > 1000 RETURN o.id AS id, o.total AS total"}
```

In Rust:

```rust
let builder = DrasiLib::builder().with_continuous_model(
    "big-orders",
    Query::cypher("MATCH (o:Order) WHERE o.total > 1000 RETURN o.id AS id, o.total AS total")
        .input("orders")
        .state_store("disk"),
);
```

What stays: a graph definition as an object, as YAML text or as a file; `apply`; `with_continuous_model` and `add_continuous_model`; `Query::cypher` and `Query::gql`; the query plugin's generated settings struct.

What leaves the public API, as read on 2026-12-26 (step A3's sorting settles the exact list):

- `config::QueryConfig`, `AssignedQueryConfig` and the `Query` case of `ContinuousModelConfig`
- `DrasiLib::add_continuous_model_config` (hidden from the docs today)
- `DrasiLibBuilder::with_query_factory`, and the query factory that `with_plugins` takes from a host's plugins
- `DrasiLib::pipeline()` and `graph::PipelineBuilder`
- `graph::ContinuousQueryFactory`, `QueryAuthoring`, `QueryConstructor`, `QueryConstruction` and `QUERY_DECLARATION_FIELD`
- The Host SDK's `PluginLibrary::query_factory`

## Part A in detail

### A1. The definition compiler puts the same parts around every query

Today the parts around a query depend on how it was described:

- **The query form and the pipeline builder** add a helper source for delayed work (`drasi.source/query-scheduled`) and a ranked queue in front of the query. The code is `lib/src/graph/runtime/query_assembly/` and `lib/src/graph/query/pipeline.rs`.
- **A definition entry** gets neither. The query wakes itself for delayed work. The compiler can add the helper source for a kind that asks for it, and it refuses the ranked queue (`lib/src/definition/compile/generated.rs`).
- **The plugin's component holds the code for both** ways of delayed work (`components/plugin-sdk/src/continuous_model/component.rs`, the notice on an input near line 401, and the wake-up further down).

Today there are also three ways to order the changes of several inputs: the ranked queue, the `inputMerge` setting of a definition entry, and the built-in component `drasi.continuous-model/source-time-merge`.

After this step the compiler builds one set of parts for every query entry, and the other ways are gone. What the parts are comes from the model:

- **Delayed work:** register lines 47, 52 and 53. The query writes its request into its own store, in the same write as its state. The delay part belongs to the query and delivers to it through a port. So the path that stays in the plugin's component is the one where the notice arrives on an input, and the query's wake-up of itself goes. The port carries a due notice, and the entry stays in the query's store until the query handles it (line 53).
- **Time ordering of inputs:** register lines 27, 28, 54, 55 and 57. The merge is DrasiLib's own built-in component (`lib/src/graph/continuous_models/time_merge.rs`), and it is not a plugin. It goes in front of every component that has an input, not only in front of a query. Five things change:
  - The compiler puts the merge in front of every component that has an input. Today nothing adds it by itself: it exists only where a definition names its kind.
  - The merge takes every input of a component. Today it takes only changes that are ordered by the time of the source change: it refuses an input that is ordered by its producer's own numbering, which its reference page says includes query results, and it refuses due notices.
  - The merge keeps the order of one sender, and with one input it passes each change straight on (line 57). Today it reorders one sender's changes too, so it holds a change until the same sender has sent a change that is later by the window, or until its longest wait is over.
  - A late change goes out on the same stream, marked late and counted. Today the default is to stop and keep the change, and the other choices send it out of a separate `late` port or drop it.
  - The ranked queue and the `inputMerge` setting no longer order inputs. Both take the earliest change that is already waiting and wait for no sender, so neither has a window.
  The due notice of a query passes through the merge like every input. How the merge treats the delay part as a sender is open issue 12, which the owner left as it is for now.
- **Line 50** is the owner's thinking and is not confirmed.

Done means: `big-orders` gets the same parts whether it is written in YAML, with `Query::cypher`, or sent in a partial definition, and a test for each of the three shows it.

### A2. Every caller of the query form moves to a definition entry

The callers are tests and test support, as far as a search by name shows. Files that mention the query form's names: 14 in `lib/tests`, 4 in `lib-integration-tests`, 8 in the Host SDK, and about 40 in `lib/src` (most of those are the form's own code, which A3 deletes).

This step comes after A1, so that a test keeps the parts around its query when it moves.

Done means: no code outside the form's own files names `QueryConfig` or `add_continuous_model_config`.

### A3. The query form and its adapter are deleted

What goes, as read today: `QueryConfig` and its builder; the route `add_continuous_model_config` → `declare_query` → `add_declared_query`; the assembly of a query form into a batch (`lib/src/graph/runtime/query_assembly/`); the update of a query through the form (`lib/src/graph/runtime/graph_query/update.rs`).

The first piece of this step is a sorting that changes nothing: for each of these files, which code only the form uses, and which code a definition entry also uses. It can be done at any time.

Done means: the names are gone from the workspace, and `lib/AGENTS.md` no longer describes the form.

### A4. The settings field that only the host reads

Not decided. On 2026-12-26 the owner said to leave it as it is for now (register line 58). The text below describes the field and what deleting it would take. It is not a step until he decides.

The field is `queryConfig`. It is a whole copy of the query form, kept inside the query's settings. It names the query's inputs, its bootstrap provider and its state store, which register line 32 does not allow. This is open issue 10.

It has four jobs today. A definition entry already has something for each:

| Job of the field today | What a definition entry has for it |
|---|---|
| Give the query form back to a program that asks | `component_entry(name)`, which gives the entry back |
| Update a query through the form | `update_component` or `apply` with the changed entry |
| Connect `big-orders` to `orders` when `orders` appears later | The wait that a definition entry already keeps for a missing input |
| Work out whether the query takes starting data | The entry's own starting-data setting (register line 37) |

Two values of the field have no confirmed place in a definition entry: the size of the ranked queue and the time limit for starting data. Each needs a place, or goes.

13 files name the field.

### A5. The wrapper factory and the "choose a query factory" hooks are deleted

Today DrasiLib wraps the plugin's factory in a factory of its own (`ContinuousQueryFactory` in `lib/src/graph/query.rs`), and the Host SDK builds the query through it (`components/host-sdk/src/plugins/factory/query.rs`). The wrapper exists for the query form.

Nothing enforces the rule of line 49 today:

- The Host SDK picks the query factory by what a plugin says it can do, not by its kind.
- `with_query_factory` and the pipeline builder take any factory.
- Any object that a program hands over can mark itself as a Continuous Query.

After this step the plugin's own factory, registered under `drasi.continuous-model/query`, is the only factory of a query. DrasiLib and the Host SDK know a query by that kind. There is no hook to choose another factory.

One point follows from line 49 and is Claude's reading: only that kind may carry the Continuous Query mark.

Done means: a second plugin that claims to be a query is refused when it is registered, and a test shows it.

### A6. The pipeline builder leaves the public API

`DrasiLib::pipeline()` lets a program assemble a query and its parts by hand. The owner's rule of 2026-12-19 is that every change of the graph goes through a definition, so this is not a public way to make a query.

Its callers are tests: 5 files in the Host SDK's tests, 5 in `lib/tests`, 1 in `lib-integration-tests`, and 1 report in `xtask`. They move to a definition entry, after A1 and with A2. The assembly code itself becomes an inside piece of the compiler in A1 where it is useful, and the rest is deleted.

Done means: `pipeline` and `PipelineBuilder` are not in the public API.

### A7. The second query component is deleted and its tests move

drasi-lib's unit tests run a query component of their own, of the kind `drasi.continuous-model/test-query`. It is 3,342 lines in three files (`lib/src/graph/query/fixture.rs` and two files under `fixture/`). It builds its own evaluator. It is compiled only for those tests and never ships. Twenty more files in `lib/src` use it.

One limit shapes this step: a unit test inside `lib/src` cannot load the real query plugin, because the plugin's host side depends on drasi-lib. So each test goes one of three ways:

1. **It needs real query results.** It moves to `lib/tests` or `lib-integration-tests`, where the real plugin is loaded.
2. **It needs only a component that passes data on.** It uses a small scripted continuous model that is not a query.
3. **It tests the query form or the test query itself.** It goes with A3.

The first piece of this step is the sorting of the tests in those twenty files into the three groups. It changes nothing and can be done at any time. The moves of group 1 come after A1.

Done means: the three fixture files are gone, and no kind but `drasi.continuous-model/query` builds a query evaluator anywhere in the workspace.

### Order inside Part A

A1 comes first. A2, A6 and the group 1 moves of A7 follow it and touch different files, so they can run at the same time with one writer each. A3 and A5 are one change, last. The query form's stored copy is the field of A4, so how far A3 can go depends on what the owner decides for A4.

## Part B in detail

No steps yet. The models are accepted. Each row becomes steps when the call site is agreed, and each step will point at a rule of a model.

| Rules of the page | What the design says | Where today's code for it is |
|---|---|---|
| P4, P5, W3 | The state of a component never depends on what its producers do. A component can start when each producer is in the graph. A producer that is not built, has stopped or has failed changes nothing at its subscribers. Only a producer that leaves the graph stops them, with a drain, and leaves them Blocked | The start that is held back behind a producer that does not run (`decide_start_members` in `lib/src/graph/engine/controller/start.rs`, `ActivationCoupling::RequiresRunning`); the failure of a producer that is put on its subscribers (`propagate` in `controller/stop.rs`); a producer that waits for its subscribers (`require_downstream_ready`) |
| K2 | A connection has no parts of its own. An input is matched to an output by the name and the kind of the port only | The claims at ports and the pipe of a connection: `match_input` in `components/contracts/src/component/compatibility.rs`, `PipeEntry` and `PipeKind` in `components/contracts/src/definition/entries.rs` |
| G1, G4 to G6 (not accepted yet) | Data flows only through a component that is Running with its switch on. A stop with a drain is the drain of the flow. A component that is gone has no position, and its readers finish its output. A new object begins again | `EdgeDelivery` in `lib/src/graph/engine/edge_delivery.rs`; `unbind_retiring` in `lib/src/graph/engine/controller/reconcile/commit.rs`; `ConfigurationChange::erased_unread` |
| F1, F2, S6 | Plumbing and flow are separate. Start, stop and drain-then-stop set a switch of the flow. The rule for the readers applies when a component is not Running or waits | The states and the `pause` and `resume` hooks of the lifecycle; the switching of connections in `lib/src/graph/engine/edge_delivery.rs` |
| C2, S3, S4 | One buffer for each OUT port, with a position for each reader. A sender waits for every reader that still processes, and a slow reader is logged | The pipe kinds in `lib/src/graph/pipe/`; the progress of a producer's ports in `lib/src/graph/engine/port_progress.rs` |
| C2, F3 | One hand-over form, push. Nothing asks a component for its next record. A push while the switch is off is refused | `Source::next`, and the admission of a source that pushes |
| C3, C4 | An OUT port has one schema and its transforms, and every reader gets that schema. An IN port has its transforms. A record that does not fit its OUT port is refused inside the step | Not looked up yet |
| C5 | Every component that has an input has the join of the graph: it puts the records of its IN ports in order within a window, and a late record is delivered marked late | The ranked queue, the `inputMerge` setting, and the `source-time-merge` component (see A1) |
| C6 | One step is one transaction: the record read, the state and the records sent | The commit of a continuous model in `components/plugin-sdk/src/continuous_model.rs` |
| C9 | The id of a record is the chain of component, port, epoch number and sequence number | The lineage of an envelope in `components/contracts/src/wire/envelope.rs`; the output incarnations in `graph::incarnations` |
| C10 | The delay of a record is a part of the component that asks, and it sends a due notice through a port | The helper source and the wake-up of a component (see A1) |
| S1, S2, S5 | The single rule for a reader whose sender stops, fails or waits. A component that fails goes on from where it was | The catch-up of a returning subscriber: `lib/src/graph/engine/edge_delivery.rs`, and `hold_live` in `lib/src/graph/bootstrap/relay.rs` |
| B1 to B7 | Three ways to start: empty, from the senders, or from a bootstrap provider. A complete restart goes on down the graph | The bootstrap ports and providers; `BootstrapWindowLimits` in `lib/src/graph/component/lifecycle.rs` |
| M1, L1 to L4 | Two graphs, the mcg and the lcg, one choice for the whole graph. In the lcg each step goes to the store whole, in order, and the two edges wait for the store | Today the choice is made for each pipe and each component (`ComponentRecovery` in `lib/src/graph/recovery.rs`, the pipes `qos.rs` and `retained.rs`) |
| L5 | An lcg refuses a component that the host hands over as an object | A host hands over an object in a component batch (`DrasiLib::add_components`, the builder's `with_components`). There is no choice for the whole graph to refuse it by |

Before any step of Part B: the call site is agreed, and the owner says that the code is to follow the models. A step that follows a rule of `graph_flow.qnt` also waits until that model is accepted.

## What was checked for this plan, and what was not

Checked on 2026-12-26, by reading the code of `drasi-core` in its working tree:

- The routes by which a query is described, and what each one builds.
- That one place in the shipped code builds the query evaluator, and that only the query plugin calls it.
- Where the field `queryConfig` is written and read, and what the query form holds.
- That the ranked queue waits for no sender.

Not checked:

- The file counts come from a search by name. A name in a comment counts too, so each count is an upper limit.
- The callers were counted and not read one by one. The unit tests of A7 are not sorted yet.
- Whether a definition entry has a place for the size of the ranked queue and for the time limit of starting data.
- Five files of `test-infra` mention one of the names that Part A removes. They were not read.
