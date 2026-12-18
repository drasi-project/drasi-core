# Transaction model

[Maintainer's guide](../../lib/docs/computation-graph-maintainers-guide.md) |
[Developer guide](../../lib/docs/developer-guide/README.md) |
[Middleware](middleware-model.md)

`TransactionModel`, the built-in kind `drasi.continuous-model/transaction`,
owns a linear sequence of transactional steps.
It is one component in the graph, not a nested graph:

```text
upstream --> TransactionModel [first --> second --> third] --> downstream
```

There are **no pipes, queues or independently scheduled tasks between the steps**.
The output event from one step is passed directly to the next.

## Query body

DrasiLib queries require an explicitly registered query factory from the query
plugin. The plugin uses `drasi-query-common` and the reusable
`QueryEvaluator` (in `drasi-core`), which contains the matching, change
detection, projection, aggregation and middleware algorithms. The standalone
`ContinuousQuery` API also uses that same evaluator; the graph does not
construct a nested standalone runtime or copy query semantics.

A query body owns the full index bundle, materialized rows, source checkpoints,
result journal and scheduling state. It is not squeezed through the linear
steps' limited key/value interface. A query's own middleware runs in that same
query transaction. Memory-only query execution is supported;
persistent atomic recovery requires a complete atomic storage bundle.
The query also supports an explicitly selected persistent non-atomic
publication protocol (`publication: nonAtomic`), which must not be described
as one atomic commit.

For the atomic profile, query state, input position, result sequence, live rows and output commit
together. Forwarding confirmation is separate. A crash after commit but before
confirmation replays saved output without running the query again. Replay uses
a fresh transport sequence while preserving logical query-result identity.
The query drains recovered output before accepting new input, and does not
evict unconfirmed output to make room.

An optional `QuerySchedulingResource` binds an independent `QueryScheduledSource`.
Bind it through the query factory's `scheduling` resource dependency. The source observes committed
due work through a read-only view and emits typed notifications. Schedule changes
commit with the query state; removing due work, reevaluating it and storing the
result commit together. Notifications never destructively remove scheduled work.

The query factory enables pending-output tracking and replay. A query is not an ordinary linear step and cannot be nested
into a transaction container.

A plugin continuous model other than a Continuous Query may declare
`Capabilities::scheduled_processing` (with `indexed_processing`, committed
input progress and `wakeups`; refused with volatile processing or non-atomic
publication) to schedule work through its indexed processing service. The Host requires
persistent atomic checkpoints and input progress for it ("scheduled
processing requires persistent atomic checkpoints").
Request/replace/cancel and explicit claim/completion enlist in that
transaction; deadline observations publish only after commit. It does not
create another transaction owner or scheduler task. See the
[plugin SDK](../../components/plugin-sdk/README.md).

## Transaction behaviour

For each new input event, the container:

1. Begins one transaction in the supplied shared storage.
2. Runs every step in order, giving each its own storage area.
3. Saves the input position and final output in that same transaction.
4. Commits, then returns the output for delivery.

If any step fails, or processing is cancelled before commit, participating writes
roll back together. The failed instance must be reconstructed before processing
continues: rollback cannot undo a badly behaved implementation's private mutable
fields or external effects.

If the process stops after commit but before delivery is confirmed, the container
replays the saved output without running the steps again. Replay uses a new
delivery number while retaining the original batch identity and logical position.

This is **not** a transaction around the upstream source or downstream reaction.
An HTTP call or another external effect cannot be rolled back by this storage
transaction.

## Shared storage foundation

Core provides an opt-in `TransactionGroup`: one storage owner,
one processor and up to 256 active journal members using the same actual
transaction. Live and scheduled query hooks can return journal mutations to
commit with processing. Rejected staging rolls back all participating writes;
failed or interrupted post-commit cache updates block the group until recovery.
Members stop independently, so stopping the processor need not stop delivery
from its journal. Dropping the group owner blocks new work while retaining
members' ability to finish storage cleanup.

Each member's outbox keys are isolated, so clearing producer output or
checkpoints need not erase journal records or metadata stored in that journal's
outbox. Groups require a dedicated store; standalone output is not migrated.

The library's `SharedStorageGroup` exposes this to the continuous-query,
durable middleware and linear-transaction factories. Its state store resource
is graph-owned; each participating QoS pipe also declares that resource using
`with_shared_storage`. Capacity reservations happen before processing and never
hold the storage transaction while waiting. Journal appends and receipts join
the producer's commit; subsequent forwarding reuses the receipts.
Transaction participants inside that host container use the same commit
through their state mailbox; no ABI extension or plugin storage handle
is needed. This does not upgrade standalone continuous models or external reactions.
See [construction and limits](pipe-qos.md#shared-produceroutput-commits).

Quiesced producer stop preserves journal delivery. Aborting active storage
instead fences all members until cleanup/reconstruction, with explicit errors
for waiting publishers and receivers. This does not support multiple query
processors in a group or make external effects transactional. Ordinary
separate-store configurations retain the forwarding confirmation described
above. A graph definition cannot declare a shared storage group: it is
available through the low-level API and the stored resource entries
`sharedStorage` and `sharedQos`.

## Which continuous models can participate

Continuous models implement `ContinuousModel` and run independently.
An implementor opts into participation by additionally implementing
`TransactionalContinuousModel`.

The additional trait declares executable input/output schemas and provides:

```rust,ignore
async fn transform_in_transaction(
    &self,
    input: ChangeEnvelope,
    context: &TransactionContext<'_>,
) -> anyhow::Result<ChangeEnvelope>;
```

The container calls this method, **not** the ordinary `start`, `transform`,
`stop`, wakeup or delivery hooks. A transactional factory must therefore create
a ready-to-use, configuration-only step, without starting workers or opening a
separate transaction.

Each step accepts one batch and returns one batch. Filtering returns an empty
change set; expansion puts multiple ordered operations in the same event. Empty
batches still pass through the remaining steps and preserve input progress.
Adjacent schemas must match exactly. Custom schemas are supported when their
implementations supply the corresponding validators.

The container rejects empty sequences, duplicate step IDs, unknown or
non-participating implementations, incompatible schemas, multiple input/output
ports, and independently scheduled work. Sources and reactions are not members.
The container itself does not implement the participation trait, so transaction
containers cannot be nested.

`MiddlewareModel` implements `TransactionalContinuousModel` and is in the
standard transactional registry (`TransactionalContinuousModelRegistry::standard`).
Its ordinary and independently durable modes remain available. A plugin
continuous model takes part when its factory declares
`Capabilities::transactional` (the SDK's `TransactionalComponent`); the Host
SDK adds every such factory to the registry it builds
(`PluginRegistry::transactional_continuous_model_registry`). Other continuous
models are **not automatically transactional participants**. Query
execution uses the dedicated body described above, not the linear participation
trait.

## Separate state for each step

`TransactionContext` provides:

- `get`, `put` and `remove` for named `ElementValue` state.
- `get_element`, `put_element` and `remove_element` for graph-element state.
- `derive` to give an output batch an intermediate identity scoped to its step,
  container and transaction, while preserving input context and lineage.

Two steps can use the same key or graph-element identity without sharing or
overwriting each other's values. Reads see that step's earlier writes in the
current transaction. Keys and stored node/relationship references are scoped
internally; emitted data keeps its original identities.

The context is borrowed only for the current call. It does not expose the
underlying provider, another step's storage, or begin/commit/rollback operations.
There is no cross-step state access: steps communicate through their output
events.

Implementors must keep all commit-sensitive state in this context. They must
not perform external side effects or background writes. The trait is an explicit
implementation contract, not a way to make arbitrary existing code atomic.
For middleware, this also applies to any custom middleware supplied by the
application.

## Configure a sequence

The definition contains the sequence and output settings; the storage provider
is supplied separately. Register the middleware kinds the steps use; this
example needs the `drasi-middleware` crate's `decoder` and `parse_json`
features (the query plugin's `middleware-decoder` and `middleware-parse-json`).

```rust,ignore
use std::{num::NonZeroUsize, sync::Arc};
use drasi_core::middleware::MiddlewareTypeRegistry;
use drasi_lib::graph::*;

let mut middleware = MiddlewareTypeRegistry::new();
middleware.register(Arc::new(drasi_middleware::decoder::DecoderFactory::new()));
middleware.register(Arc::new(drasi_middleware::parse_json::ParseJsonFactory::new()));
let registry = Arc::new(TransactionalContinuousModelRegistry::standard(Arc::new(
    middleware,
)));

let transaction_id = ComponentId::generate();
let definition = TransactionModelDefinition {
    graph_id: "processing".into(),
    id: transaction_id.clone(),
    output_stream: StreamId::try_new("decode-and-parse/out")?,
    outbox_capacity: NonZeroUsize::new(128).expect("positive capacity"),
    steps: vec![
        TransactionStepDefinition {
            name: "decode".into(),
            id: ComponentId::derive_owned(&transaction_id, "decode")?,
            implementation: ImplementationIdentity::try_new("drasi.continuous-model/transactional-middleware", "1")?,
            configuration_version: 1,
            configuration: serde_json::json!({
                "middleware": [{
                    "name": "decode-value",
                    "kind": "decoder",
                    "config": {
                        "encodingType": "base64",
                        "targetProperty": "encoded",
                        "outputProperty": "decoded",
                        "onError": "fail"
                    }
                }],
                "pipeline": ["decode-value"]
            }),
        },
        TransactionStepDefinition {
            name: "parse".into(),
            id: ComponentId::derive_owned(&transaction_id, "parse")?,
            implementation: ImplementationIdentity::try_new("drasi.continuous-model/transactional-middleware", "1")?,
            configuration_version: 1,
            configuration: serde_json::json!({
                "middleware": [{
                    "name": "parse-value",
                    "kind": "parseJson",
                    "config": {
                        "targetProperty": "decoded",
                        "outputProperty": "parsed",
                        "onError": "fail"
                    }
                }],
                "pipeline": ["parse-value"]
            }),
        },
    ],
};

let model = TransactionModel::new(
    definition,
    registry,
    provider, // Arc<dyn StateStore>
).await?;
```

Applications can register additional `TransactionalContinuousModelFactory`
implementations. Such factories return `Box<dyn TransactionalContinuousModel>`;
a boolean configuration flag cannot turn an ordinary continuous model into one.

## Storage, connections and recovery

The linear-step implementation requires **persistent storage with a complete atomic
transaction**, such as the RocksDB state store; a volatile provider is refused
("transaction model requires persistent atomic storage"). All steps use one index bundle
and session. Separate providers or sessions are not combined into a distributed
transaction.

Input connections must preserve per-stream order and apply backpressure. Every
output connection must provide durable acceptance, replay, explicit
acknowledgement and backpressure. A memory-only bounded pipe is not sufficient;
the [durable middleware guide](middleware-model.md#durable-state-and-delivery)
describes the retained-pipe setup shared by both components.

The graph calls `delivery_completed` only after every outgoing branch accepts
the batch. Unconfirmed output cannot be evicted when retention is full. Direct
callers must drain recovered output and continuations, then confirm only actual
durable acceptance; this is not acknowledgement of a reaction's external effects.

`with_source_progress` publishes the container's committed input, which a
replay-capable streaming source reads through its own port view. As with
durable middleware, this is replay-only source wiring, not a new bootstrap API.

For query-result inputs, the container checks the persistent query's identity,
reset generation and result sequence rather than an inherited raw source
position or a replay delivery number. Volatile query results and snapshot/skip control
batches are rejected. Generic producers must supply stable stream identities and
sequences across restart. A preceding durable continuous model instead supplies its
verified logical output position.

Reopen with the same graph/component identity, ordered step IDs, implementations,
versions, configuration, schemas and capacity. A changed definition is rejected,
not silently applied to saved state. Use a separate storage scope for an unrelated
pipeline. Each input, intermediate batch and final output is limited to the
64 MiB envelope encoding limit.

## Declarative graph construction

`TransactionModelFactory` is registered in `FactoryRegistry::standard()`, kind
`drasi.continuous-model/transaction`, implementation version `"1"` and
configuration version `1`. Use:

```rust,ignore
let specification = definition.specification(
    &registry,
    ResourceId::try_new("transactional-registry")?,
    ResourceId::try_new("shared-storage")?,
)?;
```

| Slot | Resource | Purpose | Count |
|---|---|---|---|
| `continuous_models` | `TransactionalContinuousModelRegistryResource` | `Component` | exactly one |
| `indexes` | `QueryStateStoreResource` (persistent and atomic) | `StateStore` | exactly one |
| `source_progress` | `QuerySourceProgressResource` | `Checkpoint` | optional |

`QueryStateStoreResource` is the state store wrapper; no hidden query is
created. The optional `source_progress` dependency supplies the container's
own `QuerySourceProgressResource`.

The specification stores the flat settings a graph definition writes:
`steps` (each with its `name`, `id`, `implementation`, `configurationVersion`,
`configuration` and the record schemas of its `input` and `output`) and
`outboxCapacity` (required, at least 1), and the derived `componentId`,
`graphId` and `stream`. The registry constructs configuration-only steps to
validate the declared ports. Factory construction must not perform I/O or side
effects. `step_descriptors()` exposes the step names and interfaces for
inspection without pretending they are independently running graph nodes.

A graph definition declares the model as a continuous model on a durable store.
Each step has a unique `name`, a `kind` that can take part in a transaction, an
optional `version` and `id`, and that kind's `config`; DrasiLib learns the
step's ports from that kind's factory:

```yaml
continuousModels:
  normalize:
    kind: drasi.continuous-model/transaction
    inputs: [orders]
    stateStore: main
    config:
      outboxCapacity: 1024
      steps:
        - name: decode
          kind: drasi.continuous-model/transactional-middleware
          config:
            middleware:
              - {kind: decoder, name: decode-value, config: {encodingType: base64, targetProperty: encoded, outputProperty: decoded}}
            pipeline: [decode-value]
        - name: parse
          kind: drasi.continuous-model/transactional-middleware
          config:
            middleware:
              - {kind: parseJson, name: parse-value, config: {targetProperty: decoded, outputProperty: parsed}}
            pipeline: [parse-value]
reactions:
  audit:
    kind: drasi.reaction/application
    completion: handled
    inputs: [{from: normalize, pipe: {kind: qos, stateStore: main, capacity: 64}}]
```

DrasiLib binds `continuous_models` to the graph's transactional registry (a
`transactionalContinuousModels` resource entry; the Host SDK builds it with
`PluginRegistry::transactional_continuous_model_registry`), and `indexes` and
`source_progress` on the component's store. A step keeps its ID while its name
stays in the list; renaming a step in place takes its `id`, and a removed step
added again is a new step with a fresh ID. The definition is refused at the
step for two steps with one name, a kind that "cannot take part in a
transaction", a step that "does not take what step `…` gives", a step setting
its kind refuses, and a step's derived setting; and at `stateStore` for a store
without `persistence` ([M1.h]).

## Checks

From the drasi-core repository root:

```bash
cargo test --locked -p drasi-lib --test transactions transaction_model
```

The tests cover one shared commit, isolated state, failure and cancellation
rollback, uncertain commit recovery, retained output replay, filtering/expansion,
custom schemas, durable graph construction and Unwind state after reconstruction.
