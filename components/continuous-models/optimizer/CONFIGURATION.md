# Continuous Optimizer: configuration

`drasi-continuous-model-optimizer` keeps a declarative mixed-integer or linear model
over its current input dataset and re-solves it in the background whenever
the inputs change. It publishes solution, status and scenario rows on a
volatile output. What it does and the rows it publishes are in the
[README](README.md); the checklist it meets is the
[continuous model standard](../STANDARD.md).

## Kinds

| Kind | Implementation | Configuration version | Ports |
|---|---|---|---|
| `drasi.continuous-model/optimization` | `1` | `1` | `in`, `out` (`drasi.graph-change`) |

## Fields

One flat object. Keys are camelCase and unknown keys are refused. Every field
except the derived `stream` and `bootstrap` is marked `live`: a change is
applied in place at a pause, abandons the running solve and starts a fresh one
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)).
Changing `stream` or `bootstrap` needs a replacement.

| Field | Type | Default | Meaning |
|---|---|---|---|
| `stream` | string, derived | the `out` stream | DrasiLib fills it (`<component id>/out` unless `streams` names one) and refuses a definition that writes it |
| `bootstrap` | boolean, derived | `false` | Whether the component loads a starting state at every start and solves it before live input (the README's [starting state](README.md#behaviour)). DrasiLib sets it: true when an input's producer provides a starting state or the component names a bootstrap provider, false with `bootstrap: none`. A host building the configuration by hand supplies it |
| `sets` | array | required | Index sets, in order, below |
| `variables` | array | required | Variable families, below |
| `constraints` | array | `[]` | Linear constraints, below |
| `objectives` | array | `[]` | Lexicographic objectives. Empty solves for feasibility only |
| `scenarios` | array | `[]` | What-if analyses, below |
| `namespace` | string | the component ID | Namespace of the emitted elements |
| `debounceMs` | integer | `100` | Quiet period after the last input change before a solve starts, at least 0 |
| `maxDelayMs` | integer | `1000` | Longest a pending change waits for a solve under continuous input; at least `debounceMs` |
| `timeLimitMs` | integer | `2000` | Solver budget shared by every objective phase of one solve, at least 1. Exhausting it reports status `limit` |
| `scenarioTimeLimitMs` | integer | `timeLimitMs` | Solver budget of each scenario, at least 1 |
| `tolerance` | number | `1e-6` | Relative slack holding an earlier objective at its optimum in later phases |
| `maxRecords` | integer | `100000` | Most retained input records, at least 1; more fails the input batch |
| `maxVariables` | integer | `100000` | Largest model in variables, at least 1; larger reports status `limit` without solving |
| `maxConstraints` | integer | `100000` | Largest model in constraints, at least 1; larger reports status `limit` without solving |
| `maxScenarios` | integer | `64` | Scenario values solved per model, at least 0; the rest report status `limit` |
| `statusLabel` | string | `OptimizationStatus` | Label of the status row |
| `scenarioLabel` | string | `OptimizationScenario` | Label of scenario rows |
| `statusSolution` | boolean | `false` | Also lists the solution rows on the status row, as `solution`: each row's properties, in row id order. A subscriber reads a whole solution there in one change (the README's [output rows](README.md#output-rows)) |
| `provenance` | `{set, properties?}` | none | Copies the first member (in key order) of `set` onto the status and scenario rows as a `provenance` map: the listed properties, or every property not starting with `$`. Null when the set is empty |

### Sets

| Form | Fields | Members and keys |
|---|---|---|
| Records | `name`, `label?`, `namespace?`, `where?`, `key?` | Input records with the label and namespace, keyed by the `key` properties or by `[$namespace, $id]` |
| Expansion | `name`, `from`, `expand: {count, index}`, `where?` | `count` copies of each member of the earlier set `from`, each with `index` = `0..count-1`, keyed by the parent key and the index |

Every condition in `where` must hold:

| Condition | Holds when |
|---|---|
| `{property, op, value}` or `{property, op, valueProperty}` | The comparison holds. `op` is `==`, `!=`, `<`, `<=`, `>`, `>=`, `in`, `notIn`, `exists` or `notExists`; `valueProperty` compares with another property of the member |
| `{inSet: <set>, match: {memberProperty: otherSetProperty}}` | Some member of the other set matches |
| `{notInSet: <set>, match}` | No member of the other set matches |

There is no join: build pair sets upstream, with a Continuous Query or a
Continuous Policy, and filter them here.

### Variables

`{name, type, over?, where?, lower?, upper?, output?}`:

| Field | Default | Meaning |
|---|---|---|
| `type` | required | `binary`, `integer` or `continuous` |
| `over` | none (one scalar variable) | One variable per member of this set |
| `lower`, `upper` | `0`, none | A number or `{property, scale?, default?}` read from the member. Not allowed for `binary` |
| `output.emit` | `true` | Publish solution rows for the family |
| `output.label` | the variable name | Label of its solution rows |
| `output.properties` | every member property not starting with `$` | Member properties copied onto its rows |
| `output.includeZero` | `false` | Publish rows whose value is zero |

### Terms, constraints, objectives and scenarios

| Item | Shape | Meaning |
|---|---|---|
| Term | `{variable, match?, where?, coefficient?}` | The family's variables that pass `where` and, inside a constraint group, whose `match` properties equal the group's. `coefficient` is a number (default 1) or `{property, scale?, default?, of?}` read from the member, or from the group with `of: group`. A missing property without `default` is a model error |
| Constraint | `{name, forEach? \| groupBy?, where?, terms, op, rhs}` | One row per filtered `forEach` member, per distinct `groupBy` tuple, or a single row. `op` is `<=`, `>=` or `==`; `rhs` is a number or a group property |
| Objective | `{name, sense, terms}` | `sense` is `minimize` or `maximize`. Each is optimized with every earlier one held at its optimum, within `tolerance` |
| Scenario | `{name, set, property, removeFrom?, removeProperty?, optimize?}` | For each distinct value of `set.property`, re-solve after removing the members whose `removeProperty` (default `property`) equals it from every set in `removeFrom` (default `[set]`). Feasibility only unless `optimize: true` |

## Example

```yaml
sources:
  cluster: {kind: drasi.source/sqlite-changes, config: {path: data/cluster.db, tables: [Pair, Workload]}}
continuousModels:
  placement:
    kind: drasi.continuous-model/optimization
    inputs: [cluster]
    config:
      sets:
        - {name: pairs, label: Pair, key: [workload, gpu]}
        - {name: workloads, label: Workload, key: [id]}
      variables:
        - {name: assign, type: binary, over: pairs}
      constraints:
        - name: one-gpu
          forEach: workloads
          terms: [{variable: assign, match: {workload: id}}]
          op: "=="
          rhs: 1
      objectives:
        - name: cost
          sense: minimize
          terms: [{variable: assign, coefficient: {property: cost}}]
      scenarios:
        - {name: gpu-loss, set: pairs, property: gpu}
```

## Capabilities

| Kind | Provides | May provide | Requires | Record namespace | Updates |
|---|---|---|---|---|---|
| `drasi.continuous-model/optimization` | volatile output identity; `startingState` on `out` | none | none | none declared (the `namespace` setting) | in place (`live` fields); wakeups for background solves |

The output is volatile and owns no durable state. `out` serves a snapshot of
the current rows. With the derived `bootstrap` setting the component loads its
inputs' current state at every start (bounded initialization) and solves it,
so a result exists without a change arriving.
