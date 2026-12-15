# Continuous Policy: configuration

`drasi-continuous-model-policy` evaluates a Rego policy once for each current input
element and maintains one decision node per input. Policies, data and the
entrypoint are all configuration; nothing is fetched at run time. What it does
is in the [README](README.md); the checklist it meets is the
[continuous model standard](../STANDARD.md).

## Kinds

| Kind | Implementation | Configuration version | Ports |
|---|---|---|---|
| `drasi.continuous-model/policy` | `1` | `1` | `in`, `out` (`drasi.graph-change`) |

## Fields

One flat object. Keys are camelCase and unknown keys are refused. The policy
is compiled when the configuration is checked: invalid Rego, an undefined
entrypoint or an over-limit module or data document refuses the
configuration before the component exists.

The **Change** column gives each field's change mark
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)):
`live` fields are applied in place, `state` is the unmarked default.

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `stream` | string, derived | the `out` stream | — | DrasiLib fills it (`<component id>/out` unless `streams` names one) and refuses a definition that writes it |
| `bootstrap` | boolean, derived | `false` | — | Whether the component loads a starting state at every start and evaluates it before live input (the README's [starting state](README.md#starting-state)). DrasiLib sets it: true when an input's producer provides a starting state or the component names a bootstrap provider, false with `bootstrap: none`. A host building the configuration by hand supplies it |
| `modules` | array of `{name, source}` | required | live | Rego modules, at least one. Names are unique and nonempty |
| `query` | string | required | live | Entrypoint rule path starting with `data.`, for example `data.gpu.placement.decision` |
| `data` | object | `{}` | live | Static JSON exposed as `data` beside the policy packages |
| `regoVersion` | `v1` or `v0` | `v1` | live | Rego syntax of every module |
| `labels` | array of strings | `[]` (every element) | state | Labels evaluated. Other elements are neither retained nor evaluated |
| `input` | template | `$properties` | live | Builds the Rego `input` from the element document, below |
| `outputLabel` | string | `PolicyDecision` | live | Label of every decision node |
| `outputProperties` | map of templates | `{decision: $decision}` | live | Output property name to a template over the result document. Names are nonempty and not reserved |
| `copyInputProperties` | boolean | `false` | live | Copy the input's properties onto the decision before `outputProperties` |
| `provenance` | boolean | `true` | live | Add `policy_hash` and `policy_input_fingerprint` |
| `onError` | `emit` or `fail` | `emit` | live | `emit` records an error decision; `fail` refuses the whole input batch |
| `strictBuiltinErrors` | boolean | `false` | live | A builtin error (division by zero) fails evaluation instead of making the expression undefined |
| `timeoutMs` | integer | `100` | live | Wall-clock budget of one evaluation, `1..=60000` |
| `timeoutCheckInstructions` | integer | `64` | live | Instructions between timeout checks, `1..=1000000` |
| `maxInputBytes` | integer | `1048576` (1 MiB) | live | Largest canonical JSON `input`, `1..=67108864` |
| `maxDecisionBytes` | integer | `1048576` (1 MiB) | live | Largest decision value, `1..=67108864` |
| `maxRetainedInputs` | integer | `100000` | live | Most inputs retained, `1..=10000000`; more fails the batch |
| `maxPolicyBytes` | integer | `1048576` (1 MiB) | live | Largest total module source, `1..=16777216` |
| `maxDataBytes` | integer | `16777216` (16 MiB) | live | Largest canonical `data`, `1..=268435456` |

Changing `bootstrap` or `labels`, or lowering `maxRetainedInputs` below the
live input count, needs a replacement; every other change is applied in place at a pause
(see the README's [managed updates](README.md#managed-updates)).

### Templates

Templates are JSON values. Objects and arrays are walked recursively; a string
beginning with `$` is a selector and every other value is a literal. `$$`
starts a literal string with `$`. A selector is a root followed by
dot-separated keys or array indexes, for example `$properties.cluster.region`
or `$decision.reasons.0`.

| Template | Roots |
|---|---|
| `input` | `$id`, `$namespace`, `$kind` (`node` or `relation`), `$labels`, `$properties`, `$in_node` and `$out_node` (relations, each `{namespace, id}`); `$` alone is the whole element document |
| `outputProperties` | `$decision`, `$input`, `$element` (the element document), `$status`, `$error` |

A missing value omits an object member or a top-level property and makes an
array element `null`. A missing `input` as a whole is an evaluation error.
Date-time properties reach Rego as strings. The reserved output names are
`policy_status`, `policy_error`, `policy_hash` and `policy_input_fingerprint`.

## Example

```yaml
sources:
  pairs: {kind: drasi.source/sqlite-changes, config: {path: data/gpu.db, tables: [PlacementPair]}}
continuousModels:
  placement-eligibility:
    kind: drasi.continuous-model/policy
    inputs: [pairs]
    config:
      modules:
        - name: placement.rego
          source: |
            package gpu.placement
            import rego.v1
            decision := {"allow": input.cluster.gpus > 0, "reasons": []}
      query: data.gpu.placement.decision
      labels: [PlacementPair]
      input: {workload_id: $properties.workload_id, cluster: $properties.cluster}
      outputLabel: PlacementEligibility
      outputProperties: {workload_id: $input.workload_id, allowed: $decision.allow}
      timeoutMs: 50
```

## Capabilities

| Kind | Provides | May provide | Requires | Record namespace | Updates |
|---|---|---|---|---|---|
| `drasi.continuous-model/policy` | volatile output identity; `startingState` on `out` | none | none | from its input | in place (`live` fields) |

State is in memory only: the retained inputs and published decisions. `out`
serves a snapshot of the current decisions while running. With the derived
`bootstrap` setting the component loads its inputs' current state at every
start (bounded initialization; the README's
[starting state](README.md#starting-state)). There is no durable storage,
replay or snapshot-and-follow.
