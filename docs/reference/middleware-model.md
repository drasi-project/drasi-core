# Middleware model

[Maintainer's guide](../../lib/docs/computation-graph-maintainers-guide.md) |
[Schemas, ports, and pipes](schemas-ports-pipes.md) |
[Transactions](transaction-model.md)

`MiddlewareModel`, the built-in kind
`drasi.continuous-model/transactional-middleware`, runs the same middleware
used by Continuous Queries, without requiring a query. Its input and output
are graph-node and relationship changes using `GraphChangeCodec`.

```text
Producer A --\
             >-- MiddlewareModel --> query, continuous model or reaction
Producer B --/
```

Each producer must expose a graph-change output port. It can be a source or
another continuous model. Query-result rows and custom record formats are rejected
as incompatible; they are not silently converted into graph nodes.

Middleware can also be a step inside a
[TransactionModel](transaction-model.md). In that mode its
previous-element state is supplied by the container, and its writes commit with
all the other steps rather than in a separate middleware transaction.

## Configure a sequence

The middleware implementations are in the `drasi-middleware` crate, one
Cargo feature per kind (the `parseJson` kind's feature is `parse_json`).
Enable the ones you use. For example:

```toml
drasi-middleware = { path = "../drasi-core/middleware", features = [
  "decoder",
  "parse_json",
  "promote"
] }
```

Configuration follows the query middleware format:

- `middleware` declares named middleware instances with `kind`, `name` and `config`.
- `pipeline` lists those names in execution order.
- Every connected producer uses this sequence. Use separate continuous models if
  different producers need different sequences.

Register their factories in a `MiddlewareTypeRegistry`, then build the
model:

```rust,ignore
use std::sync::Arc;
use drasi_core::middleware::MiddlewareTypeRegistry;
use drasi_lib::graph::{
    ComponentId, MiddlewareModel, MiddlewareModelDefinition, StreamId,
};

let mut registry = MiddlewareTypeRegistry::new();
registry.register(Arc::new(drasi_middleware::decoder::DecoderFactory::new()));
registry.register(Arc::new(drasi_middleware::parse_json::ParseJsonFactory::new()));
registry.register(Arc::new(drasi_middleware::promote::PromoteMiddlewareFactory::new()));
let registry = Arc::new(registry);

let definition = MiddlewareModelDefinition {
    id: ComponentId::generate(),
    output_stream: StreamId::try_new("normalize/out")?,
    middleware: serde_json::from_value(serde_json::json!([
        {
            "kind": "decoder",
            "name": "decode",
            "config": {
                "encodingType": "base64",
                "targetProperty": "encoded",
                "outputProperty": "decoded",
                "onError": "fail"
            }
        },
        {
            "kind": "parseJson",
            "name": "parse",
            "config": {
                "targetProperty": "decoded",
                "outputProperty": "parsed",
                "onError": "fail"
            }
        },
        {
            "kind": "promote",
            "name": "extract",
            "config": {
                "mappings": [{"path": "$.parsed.value", "targetName": "value"}],
                "onConflict": "overwrite",
                "onError": "fail"
            }
        }
    ]))?,
    pipeline: vec!["decode".into(), "parse".into(), "extract".into()],
};

let model = MiddlewareModel::new(definition, registry.clone())?;
```

This constructor keeps state in memory. Use the durable constructor below when
the pipeline must recover after a process restart. Persistent queries reject
known volatile middleware output rather than treating that pipeline as recoverable.

For a node with `encoded: "eyJ2YWx1ZSI6NDJ9"`, this adds decoded JSON text,
a parsed object and a top-level `value: 42`. Reversing the sequence does not
produce the same result: parsing needs the decoder's output first.

An update that leaves `encoded` alone passes all three steps unchanged. With
`onError: fail`, an insert or replacement without `encoded` fails at the
decoder, and an update that removes `encoded` also removes `decoded` and
`parsed` and then fails at `promote`, whose path selects nothing.

The registry contains the middleware kinds you register, including custom
`SourceMiddlewareFactory` implementations
(`drasi_middleware::source_middleware_factories()` returns every kind the
build enables). Unknown kinds ("middleware kind … is not registered"),
duplicate names ("duplicate middleware name"), missing pipeline names
("pipeline references undeclared middleware …") and invalid middleware
configurations return errors. Middleware setting keys are camelCase, as each
kind's configuration type names them (`targetProperty`, `onError`).

## Connect components

The continuous model has an input named `in` and an output named `out`.
Multiple producers can connect to `in`. Bind `out` to the same stream ID used
in its definition.

The following example uses memory-only middleware and connections. Durable
middleware has stronger connection requirements, described below.

This graph fragment assumes `producer_a`, `producer_b` and `subscriber` are already
constructed boxed graph components with matching ports and graph-change formats,
whose component IDs are `a`, `b` and `c`; the model's ID is `definition.id`:

```rust,ignore
use drasi_lib::graph::*;

let port = |component: &ComponentId, port: &str| -> anyhow::Result<Endpoint> {
    Ok(Endpoint::new(component.clone(), PortId::try_new(port)?))
};
let normalize = definition.id.clone();

let mut graph = Graph::builder("normalization")
    .source(ComponentName::try_new("producer-a")?, producer_a)
    .source(ComponentName::try_new("producer-b")?, producer_b)
    .continuous_model(ComponentName::try_new("normalize")?, Box::new(model))
    .reaction(ComponentName::try_new("subscriber")?, subscriber)
    .bind_stream(port(&a, "out")?, StreamId::try_new("a/out")?)
    .bind_stream(port(&b, "out")?, StreamId::try_new("b/out")?)
    .bind_stream(port(&normalize, "out")?, StreamId::try_new("normalize/out")?)
    .connect(
        EdgeDefinition::new(port(&a, "out")?, port(&normalize, "in")?),
        Box::new(BoundedPipeConfig { capacity: 128 }),
    )
    .connect(
        EdgeDefinition::new(port(&b, "out")?, port(&normalize, "in")?),
        Box::new(BoundedPipeConfig { capacity: 128 }),
    )
    .connect(
        EdgeDefinition::new(port(&normalize, "out")?, port(&c, "in")?),
        Box::new(BoundedPipeConfig { capacity: 128 }),
    )
    .build()?;

graph.start()?.await?;
graph.dispose().await?;
```

The finite-source version of this arrangement is covered by the
[continuous model tests](../../lib/tests/transactions/middleware.rs).
In a `DrasiLib` instance, declare it in a graph definition as a continuous
model of kind `drasi.continuous-model/transactional-middleware`, with its producers as inputs; see
[declarative construction](#declarative-construction-and-checks).

## Which middleware fits

All seven kinds operate on this graph-change format:

| Kind | `drasi-middleware` feature | Behaviour |
|---|---|---|
| `decoder` | `decoder` | Decode an encoded property value |
| `parseJson` | `parse_json` | Parse a string property into a structured value |
| `promote` | `promote` | Copy selected nested properties to named top-level properties |
| `relabel` | `relabel` | Change node/relationship labels, including delete metadata |
| `map` | `map` | Filter or reshape changes; can produce several nodes/relationships and rewrite identities |
| `jq` | `jq` | Filter or reshape changes using jq; can produce several graph changes |
| `unwind` | `unwind` | Expand arrays into child nodes and optional relationships; remove old children on updates/deletes |

The query plugin exposes the same kinds as its `middleware-*` features
(`middleware-parse-json` for `parseJson`); all but `middleware-jq` are on by
default.

`map` and `jq` are not limited to editing one property. Their output remains
ordered graph changes. `unwind` is not stateless: it reads previous parent
elements to determine which child records must be deleted.

The continuous model therefore keeps previous emitted elements in an owned index:
in memory with `new`, or in persistent storage with `new_durable`. Patch updates
merge missing properties when updating this saved view, as the query does after
middleware processing.

`decoder`, `parseJson` and `promote` handle an update by what it does to their
source property (for `promote`, the top-level property each path names). An
update that neither sets nor removes it passes through unchanged, whatever
`onError` says. An update that sets it is converted as an insert is; one that
removes it makes `decoder` and `parseJson` remove their output property too,
unless the update sets it. `onError: fail` fails the change when the source
property is missing from an insert or replacement, has the wrong type or
cannot be converted, and when a `promote` path selects no value or several,
including from an update that removes the path's property or for a path that
names no top-level property; `skip` passes the change on without that
conversion, and `promote` then leaves the promoted property as it was.
`parseJson` reads its text as external JSON: an object shaped like Drasi's
date-time envelope stays an object, and a number no element value can hold is
a conversion error ("JSON in property '…' holds a number no element value can
hold") that `onError` handles.
See the [middleware reference](../../middleware/README.md) for their configurations.

For Unwind, an update's children are selected from the previous parent merged
with the update, so an update that leaves the selected array out keeps its
children, re-emitted as updates. An update that removes the array property, or
a replacement without it, deletes them, and an insert without it creates none.
A later pipeline step must also retain the parent/child records that Unwind
will need to look up on the next update or deletion, including their
identities and selected array properties.

`relabel` followed by `unwind` works when the renamed label matches Unwind's
configuration. Two Unwind steps can expand nested arrays when the second step
matches the child labels produced by the first. Their derived changes retain
the middleware's order, including child changes before their parent.

## Durable state and delivery

Use `new_durable` with a persistent `StateStore`. The store must
commit element changes, input progress and saved outputs together. An in-memory,
incomplete or non-atomic provider is rejected; there is no fallback to memory.

Replace the earlier constructor with:

```rust,ignore
use std::num::NonZeroUsize;
use drasi_lib::graph::DurableMiddlewareOptions;

let model = MiddlewareModel::new_durable(
    definition,
    registry,
    provider, // Arc<dyn StateStore> backed by persistent storage
    DurableMiddlewareOptions {
        graph_id: "normalization".into(),
        outbox_capacity: NonZeroUsize::new(1024).expect("positive capacity"),
    },
).await?;
```

Any persistent `StateStore`, such as the RocksDB state
store, can be supplied. Use an isolated provider scope for each logical
graph; the middleware exclusively owns its returned index bundle.

Durable mode requires:

- Input connections that preserve each stream's order and apply backpressure.
- **Every output connection** to provide durable acceptance, replay, explicit
  acknowledgement, backpressure and per-stream ordering. A `BoundedPipeConfig`
  alone is not enough. Use a durable `qos` channel (`QosPipeConfig`) or a
  durable `RetainedPipeConfig` with `RetentionPolicy::Backpressure`, whose
  store is an `IndexedEnvelopeStore` on a separate persistent index bundle
  for each connection. In a graph definition, use a `qos` pipe with a
  durable `stateStore`.
- The same graph/component identity, output stream and configuration when
  reopening existing state, including retention capacity. Changed ownership or
  configuration is rejected (`MiddlewareRecoveryError::ConfigurationChanged`).
- Restart-stable input stream IDs and sequence numbers when the producer sends
  generic graph events without raw source metadata. Middleware cannot recover a
  producer that silently resets those identities.

The graph enforces these connection requirements. It confirms a middleware
output only after every outgoing branch has accepted it durably. This does not
mean that every reaction has finished its external action.

On restart, middleware restores its previous elements and replays saved output
whose delivery was not confirmed. It does **not** run the middleware again on
that already-committed input. This covers both lost delivery and lost delivery
acknowledgements. Replay precedes new input, and preserves the saved batch's
identity while assigning a new delivery number. Downstream queries use the saved
middleware output position to avoid applying that batch twice.
If a repeated input's confirmed output has already left the middleware's retained
history, it can produce no new output: the durable outgoing connections already
own any remaining delivery. This is not permission to discard unconfirmed output.

`outbox_capacity` counts input batches, including empty filtered batches. Pending
output is never evicted just to make room. Direct calls return
`MiddlewareRecoveryError::RetentionExhausted` when unconfirmed output fills the
limit; deliver and confirm it before retrying the input.

For replay-capable source adapters, bind a `QuerySourceProgress` resource owned
by the middleware through `with_source_progress` (durable middleware only:
"source recovery progress requires durable middleware"). The source reads its
own port view, which the graph keeps from the middleware's committed input, not
from a downstream query's different positions. Configure these adapters with
`enable_bootstrap=false`: this is a replay-only streaming path, not a
middleware bootstrap/reset API. A source that binds another component's
progress instead of its own port view is refused ("source progress must be the
source's own port view in this graph").

When calling the continuous model directly instead of through the graph, drain
`on_wakeup`/`continue_transform` output before new input and call
`delivery_completed(&outputs)` only after **all** branches accept durably.
The graph driver performs these steps automatically.

The [durability tests](../../lib-integration-tests/tests/middleware_durability.rs)
show real storage reopening and Unwind cleanup. The
[recovery tests](../../lib/tests/transactions/middleware_recovery.rs) include complete
durable graph construction, fanout, source replay and injected storage failures.

## Event behaviour and limits

- Each new input produces one saved batch containing all expanded changes.
  Expansion does not split one source sequence across several output events;
  recovery can deliver that same batch again.
- If all changes are filtered out, the output is an empty change batch. This lets
  downstream queries record input progress without inventing a data change.
- The input event is not modified. Its annotations, source metadata, profiling,
  event time and source position are preserved, along with the reference to
  the input event.
- The output uses the continuous model's own stream and increasing sequence number.
  Multiple input streams do not imply a new global event-time order.
- A graph full replacement reaches the middleware as one
  `SourceChange::Replace`, which replaces the whole element (omitted
  properties are dropped). A deletion that carries the old record takes its
  labels from it. Updates and replacements do not carry a copy of the old
  record in the output.
- Identity-only deletions carry no labels. For middleware that selects by label,
  supply delete metadata or the old record, not just its identity.
- Built-in middleware passes future notifications through rather than rewriting
  them as ordinary records.
- Do not leave the same middleware configured on a downstream query unless you
  intend it to run a second time.

Successful stop/start retains the index and output counter. Failed or cancelled
processing can leave incomplete internal work, so that continuous model instance
requires reconstruction rather than pretending it can safely continue.
Use a middleware's supported skip policy when bad records should not stop processing.

With `new`, the saved index is **not durable**. Rebuilding that volatile component
loses its state and counter; a persistent downstream query does not repair that.
With `new_durable`, the index, progress and output are restored from storage.
Durability covers the supplied index and emitted changes, not private mutable
state or external side effects inside custom middleware.

Queue limits count events, not expanded records or bytes. A middleware that
expands a very large array can still allocate a large result batch.

## Declarative construction and checks

`MiddlewareModelFactory` is in `FactoryRegistry::standard()`, kind
`drasi.continuous-model/transactional-middleware` (`TRANSACTIONAL_MIDDLEWARE_KIND`),
implementation version `"1"` and configuration version `1`.
`definition.specification(registry)` creates its specification, where
`registry` is the ID of a `ResourcePurpose::Middleware` resource containing
`QueryMiddlewareResource(Arc<MiddlewareTypeRegistry>)`.

Its settings are `middleware` (array, required), `pipeline` (array, required)
and, on a durable store, `outboxCapacity`; `stream`, `graphId` and `volatile`
are derived settings that a graph definition fills in (see
[plugin settings](graph-definition.md#plugin-settings)). `outboxCapacity` is
required on a durable store and refused on a volatile one ("missing
configuration field outboxCapacity: a middleware model on a durable store
keeps its accepted outputs until every subscriber has acknowledged them";
"configuration field outboxCapacity applies only to a middleware model on a
durable store"). The [factory test](../../lib/tests/transactions/middleware_factory.rs)
shows the complete resource declaration and graph.

A graph definition declares it as a continuous model:

```yaml
continuousModels:
  cleaned:
    kind: drasi.continuous-model/transactional-middleware
    inputs: [orders]
    stateStore: main
    config:
      middleware:
        - {kind: relabel, name: rename-order, config: {labelMappings: {Order: PurchaseOrder}}}
      pipeline: [rename-order]
      outboxCapacity: 1024
reactions:
  audit:
    kind: drasi.reaction/application
    completion: handled
    inputs: [{from: cleaned, pipe: {kind: qos, stateStore: main, capacity: 64}}]
```

DrasiLib binds the `middleware` slot to the graph's middleware registry (a
`middleware` resource entry, which the host resolves: the Host SDK's
`HostManagementResources` takes its registry when constructed, and
`linked_middleware_registry()` returns the kinds the build links). On a
durable store it also binds `indexes` to the store and `source_progress` to
the component's own saved input positions; on a volatile store it binds
neither.

| Slot | Resource | Purpose | Count |
|---|---|---|---|
| `middleware` | `QueryMiddlewareResource` | `Middleware` | exactly one |
| `indexes` | `QueryStateStoreResource` | `StateStore` | one when durable, none when volatile |
| `source_progress` | `QuerySourceProgressResource` | `Checkpoint` | optional, durable only |

For durable mode, use
`definition.durable_specification(registry, indexes, options)`.
It sets `volatile: false`, `graphId` and `outboxCapacity`, and adds an `indexes`
dependency containing a `QueryStateStoreResource`. An optional
`source_progress` dependency can contain the middleware's
`QuerySourceProgressResource`.

From the drasi-core repository root:

```bash
cargo test --locked -p drasi-lib --test transactions middleware

cargo test --locked -p lib-integration-tests \
  --test middleware_durability
```

The tests use the middleware crate's `decoder`, `map`, `parse_json`,
`promote`, `relabel` and `unwind` features, which drasi-lib's tests enable on
their dev-dependency; DrasiLib itself has no middleware features. jq middleware
is a feature of the middleware crate and the query plugin (`middleware-jq`) and
needs the system jq library (`bundled-jq` builds it).
