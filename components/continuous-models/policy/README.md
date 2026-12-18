# Continuous Policy (Rego)

`drasi-continuous-model-policy` provides `drasi.continuous-model/policy`
(implementation `"1"`, configuration version `1`). It evaluates user-supplied
[Rego](https://www.openpolicyagent.org/docs/latest/policy-language/) policies
with the embedded [regorus](https://github.com/microsoft/regorus) engine
(`=0.12.0`). It evaluates once for each current input element and maintains one
decision record per input. Both `in` and `out` use the standard
`GraphChangeCodec`.

```sh
cargo build -p drasi-continuous-model-policy --features dynamic-plugin
```

Load the resulting plugin library through the Host SDK, or use `plugin()` /
`ContinuousPolicyFactory` for plugin SDK registration. Nothing is fetched at runtime:
policies, data and the entrypoint are all configuration. It is a volatile
continuous model with bounded bootstrap and continuations, as the
[continuous model standard](../STANDARD.md) describes.

## Configuration

Every field, default, the template syntax and an example definition are in
[CONFIGURATION.md](CONFIGURATION.md). The required fields are `modules` and
`query`. The policy is compiled when the configuration is checked, so invalid
Rego, an undefined entrypoint rule, or an over-limit module or data document
refuses the configuration before the component exists.

## Decisions

Each retained input has exactly one decision node. The node has the input's
`ElementReference`, the label `outputLabel` and the input's effective time.
Its properties are:

- the copied input properties, when enabled;
- `outputProperties`;
- `policy_status`: `"decided"`, `"undefined"` (the entrypoint produced no
  value) or `"error"`;
- `policy_error`, only for errors (runtime failures, timeouts,
  size limits, missing input);
- when `provenance` is enabled:
  - `policy_hash`: `sha256:` over the canonical Rego version, modules, query
    and data;
  - `policy_input_fingerprint`: `sha256:` over the canonical `input` JSON.

Rego sets are returned as sorted arrays, and object keys are canonicalized.
Equal inputs and policies therefore always produce identical decisions.

Inserts, replacements and patches (`ElementPatch` over the retained image)
re-evaluate the affected input from its final image in the batch. A changed
decision is emitted as an insert or replacement; an unchanged decision emits
nothing. Deleting an input, or relabelling it out of `labels`, retracts its
decision. A patch for an unretained element that matches `labels` is rejected;
one that does not match is ignored. `Future` operations are rejected. A
staging failure, `onError: "fail"` evaluation error or retention-limit breach
rejects the whole batch without advancing state or the output sequence. One
output envelope is produced per accepted input envelope, including an empty
progress-only envelope.

### Determinism and limits

Policies cannot read the clock, network or randomness. `time.now_ns`,
`rand.intn`, `uuid.rfc4122`, `http.send`, `opa.runtime` and
`net.lookup_ip_addr` are replaced by extensions that always fail evaluation,
whatever `strictBuiltinErrors` is set to. Engine `print` output is captured and discarded.

`timeoutMs` uses regorus' cooperative execution timer. It checks every
`timeoutCheckInstructions` instructions. It bounds runaway policies, but it is
wall-clock time. A policy that finishes close to the limit can therefore succeed
or time out depending on machine load. Choose a generous bound. There is no
memory limit: regorus' allocator-based limits require a global allocator, which
a plugin must not install. Use the byte limits and `maxRetainedInputs` to
bound memory instead.

## Managed updates

The component supports update planning and in-place apply. Changing `stream`,
`bootstrap` or `labels`, or lowering `maxRetainedInputs` below the live input
count, requires `Replace`. Every other change, including modules, data, query,
templates, output label and limits, is applied at a `Pause` boundary:

1. The proposed policy is compiled.
2. Every retained input is re-evaluated against it, with cooperative yields
   and cancellation.
3. Only decisions that differ from the published ones are queued.

If any re-evaluation fails under `onError: "fail"`, or apply is cancelled,
the update is refused and the live configuration is unchanged. After resume,
queued changes are emitted through continuations in batches of 1024. Their
effective time is no earlier than the latest committed input. New input for a
queued element supersedes its queued change.

## Starting state

Bootstrap profile: **bounded (volatile) initialization**, used when the
derived `bootstrap` setting is true.

At every start the component discards its retained inputs and loads the
current state of its inputs, or the records of the bootstrap provider the
definition names, before it accepts live input. When the whole state has
arrived it evaluates every loaded element:

- On the first start of an object the decisions become the starting state of
  `out`. Nothing is emitted for them: a subscriber reads them as its own
  starting state.
- On a later start of the same object the decisions are compared with the
  ones it published before it stopped, and only the differences are emitted
  (inserts, updates, and deletes for elements that went away while it was
  stopped), through continuations in batches of 1024.

Until then `out` returns `NotReady` and input is refused. An evaluation that
fails under `onError: "fail"` fails the start and publishes nothing. Live
input the starting state already covers (by the position its producer gave
the state) is skipped: it emits nothing.

The starting state must end with a quiescent completion or with the output
positions of the producers it was read from, which is what the state of a
query or of another volatile continuous model gives. A state that ends at a
source position is not accepted: the connection is refused when it binds and
the component reports the binding failure. Declare `bootstrap: none` on the
component, or `initialState: false` on that input, to follow its changes
only.

A producer that serves no state, such as an application source without a
bootstrap provider, leaves `bootstrap` false. The component then starts
empty, evaluates only elements that arrive as changes, and a stop then start
on the same object keeps the retained inputs and decisions. When `bootstrap`
is true and no input has a state to give at a start, the loaded state is
empty: a later start of the same object then retracts the decisions it had
published.

## Storage, snapshots and lifecycle

Recovery model: state is **memory-backed and volatile**. The component
retains the current full inputs and published decisions. `out` exposes a
coherent snapshot of the current decisions while running. Before start, while
stopped or while the starting state loads it returns `NotReady`, and after
erase it returns `Retired`. Pause refuses input until resume. Disposal with
erase (only while stopped) clears state and permanently fences the instance.
Reconstruction starts empty with a new volatile epoch and rebuilds its
decisions from the starting state; without one, rebuild it from full upstream
inputs.

Known limitations: there is no durable storage, replay or snapshot-follow. A
subscriber that keeps its own progress across restarts cannot resume from this
component's output; it takes the output's current state again.
