# Continuous Query: configuration

`drasi-continuous-query` runs a Cypher or GQL query continuously over its
inputs and publishes the changes to the query's result rows. It is a stateful
continuous model on the shared runtime. What it does is in the
[README](README.md); the checklist it meets is the
[continuous model standard](../STANDARD.md).

## Kinds

| Kind | Implementation | Configuration version | Ports |
|---|---|---|---|
| `drasi.query/indexed` | `1` | `1` | `in`, `out` (`drasi.graph-change`) |

## Fields

One flat object. Keys are camelCase and unknown keys are refused. The
**Change** column gives each field's change mark
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks));
`state` is the unmarked default, and derived settings never count as a change.

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `query` | string | required | state | The query text. It must parse in `language` |
| `language` | `cypher` or `gql` | `cypher` | state | Query language |
| `inputs` | array, derived | one item per definition input | — | `{component, port, nodes, relations, pipeline}` per input, in order. DrasiLib fills `component` and `port`; the definition input's `config` supplies `nodes`, `relations` and `pipeline` |
| `middleware` | array of `{name, kind, config}` | `[]` | state | Middleware the inputs' `pipeline`s name. Names are unique |
| `joins` | array of `{id, keys}` | `[]` | state | Synthetic joins: `keys` is at least two `{label, property}`. IDs are unique; order does not matter |
| `result` | `{label}` | `{label: Result}` | state | Node label of result rows; nonempty |
| `sourceTransactions` | `{maxChanges, maxBytes, maxDurationMs}` | none | state when added or removed | Keep each source transaction complete. Every limit is required and positive, and changing one is `runtime`. Requires atomic publication on a persistent store |
| `stream` | string, derived | the `out` stream | — | DrasiLib fills it (`<component id>/out` unless `streams` names one) |
| `bootstrap` | boolean, derived | — | — | True when the component's `bootstrap` names a provider or an input supplies starting state |
| `volatile` | boolean, derived | — | — | True when the component's `storage` is volatile (`memory`) |
| `publication` | `atomic` or `nonAtomic`, derived | `atomic` | — | The component's `publication` |
| `recovery` | `strict` or `autoReset` | `strict` | runtime | What happens to retained state that cannot be reused. `autoReset` requires `bootstrap` |
| `resetConfiguration` | boolean | `false` | runtime | Reset retained state when the configuration changed |
| `outboxCapacity` | integer | `1000` | live | Retained output history, at least 1. It may grow in place |

`middleware[].kind` is one of the kinds the library was built with, published
as a schema constraint: `decoder`, `map`, `parseJson`, `promote`, `relabel`
and `unwind`, plus `jq` in a build with the `middleware-jq` feature. Each
kind's `config` is described in the
[middleware crate](../../../middleware/README.md).

## Example

```yaml
storage:
  main: {kind: drasi.rocksdb/indexes, config: {path: indexes}}
sources:
  shop:
    kind: drasi.sqlite/replay-transactions
    storage: main
    config: {path: data/shop.db, tables: [Order, Customer]}
continuousModels:
  late-orders:
    kind: drasi.query/indexed
    storage: main
    inputs:
      - from: shop
        config: {nodes: [Order, Customer], pipeline: [tidy]}
    config:
      query: >
        MATCH (o:Order)-[:PLACED_BY]->(c:Customer)
        WHERE o.status = 'late'
        RETURN o.id AS order_id, c.name AS customer
      joins:
        - id: PLACED_BY
          keys: [{label: Order, property: customer_id}, {label: Customer, property: id}]
      middleware:
        - {name: tidy, kind: relabel, config: {labelMappings: {Orders: Order}}}
      result: {label: LateOrder}
```

## Capabilities

| Kind | Provides | May provide | May require | Record namespace | Updates |
|---|---|---|---|---|---|
| `drasi.query/indexed` | `startingState` on `out` | `persistence`; durable or volatile output identity; `restartableOutput`, `replay` and `atomicCommit` on its output | `persistence` of the `processing` slot; `restartableOutput` of each input; `stableComponentIds` | the output dataset | in place: `outboxCapacity` grows |

The query's semantic kind is `continuousQuery`. In memory its output has a
volatile identity; on a persistent store it has a durable identity with
`replay` (and `atomicCommit` under atomic publication). `out` serves
current-state, snapshot-and-follow and replay reads.
