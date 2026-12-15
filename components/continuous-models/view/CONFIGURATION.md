# Continuous View: configuration

`drasi-continuous-model-view` maintains a transformed dataset: it applies a
middleware pipeline to each input's complete current image and publishes the
difference between the previous and the new projection. It is a stateful
continuous model. What it does is in the [README](README.md); the checklist
it meets is the [continuous model standard](../STANDARD.md).

## Kinds

| Kind | Implementation | Configuration version | Ports |
|---|---|---|---|
| `drasi.continuous-model/view` | `1` | `1` | `in`, `out` (`drasi.graph-change`) |

## Fields

One flat object. Keys are camelCase and unknown keys are refused. The
**Change** column gives each field's change mark
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks));
`state` is the unmarked default, and derived settings never count as a change.
Retained state is reused only with the same `middleware` and `pipeline`.

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `middleware` | array of `{name, kind, config}` | required | state | Named middleware declarations. Names are unique |
| `pipeline` | array of names | required | state | Declared names applied in order. An empty pipeline is an identity view |
| `stream` | string, derived | the `out` stream | — | DrasiLib fills it (`<component id>/out` unless `streams` names one) and refuses a definition that writes it |
| `bootstrap` | boolean, derived | — | — | True when the component's `bootstrap` names a provider or an input supplies starting state |
| `volatile` | boolean, derived | — | — | True when the component's `stateStore` is volatile (`memory`) |
| `publication` | `atomic` or `nonAtomic`, derived | `atomic` | — | The component's `publication` |
| `recovery` | `strict` or `autoReset` | `strict` | runtime | What happens to retained state that cannot be reused. `autoReset` requires `bootstrap` |
| `resetConfiguration` | boolean | `false` | runtime | Reset retained state when the configuration changed |
| `outboxCapacity` | integer | `1` | runtime | Committed outputs retained for replay and restart delivery, at least 1 |

`middleware[].kind` is one of `decoder`, `map`, `parseJson`, `promote` and
`relabel`, as for the [Continuous Middleware](../middleware/CONFIGURATION.md).
Every step receives a complete image and must return complete images, so a
`map` declares only `insert` rules, and a rule's `op` is `Insert` or
`Replace`. The published schema says so, and the graph refuses `update` or
`delete` rules when it binds the view.

## Example

```yaml
sources:
  parents: {kind: drasi.source/sqlite-changes, config: {path: data/family.db, tables: [Parent]}}
continuousModels:
  active-children:
    kind: drasi.continuous-model/view
    inputs: [parents]
    config:
      middleware:
        - name: children
          kind: map
          config:
            Parent:
              insert:
                - condition: "$[?(@.active == true)]"
                  selector: "$.children[*]"
                  id: "$['$selected'].id"
                  label: Child
                  properties: {name: "$['$selected'].name", parent: $.parentId}
      pipeline: [children]
```

The view runs in memory here. On a persistent store it also needs inputs
whose output survives a restart
([connection rules](../../../docs/reference/capabilities.md#connection-rules)).

## Capabilities

| Kind | Provides | May provide | May require | Record namespace | Updates |
|---|---|---|---|---|---|
| `drasi.continuous-model/view` | `startingState` on `out` | `persistence`; durable or volatile output identity; `restartableOutput`, `replay` and `atomicCommit` on its output | `persistence` of the `processing` slot; `restartableOutput` of each input; `stableComponentIds` | from its input | none in place |

In memory the view has a volatile output identity and every initialization
publishes a new output epoch. On a persistent store it has a durable identity
with `replay` (and `atomicCommit` under atomic publication). `out` serves
current-state, snapshot-and-follow and replay reads.
