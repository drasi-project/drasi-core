# Continuous Policy (Rego)

`drasi-continuous-policy` provides `drasi.standard/policy`
(implementation `"1"`, configuration version `1`). It evaluates user-supplied
[Rego](https://www.openpolicyagent.org/docs/latest/policy-language/) policies
with the embedded [regorus](https://github.com/microsoft/regorus) engine
(`=0.12.0`). It evaluates once for each current input element and maintains one
decision record per input. Both `in` and `out` use the standard
`GraphChangeCodec`.

```sh
cargo build -p drasi-continuous-policy --features dynamic-plugin
```

Load the resulting plugin library through the Host SDK, or use `plugin()` /
`ContinuousPolicyFactory` for plugin SDK registration. Nothing is fetched at runtime:
policies, data and the entrypoint are all configuration.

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

The component supports update planning and in-place apply. Changing `stream`
or `labels`, or lowering `maxRetainedInputs` below the live input count,
requires `Replace`. Every other change, including modules, data, query,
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

## Storage, snapshots and lifecycle

State is **memory-backed and volatile**. The component retains the current full
inputs and published decisions. `out` exposes a coherent snapshot of the
current decisions while running. Before start or while stopped it returns
`NotReady`, and after erase it returns `Retired`. Pause refuses input until
resume. Stop then start on the same object preserves state. Disposal with erase
(only while stopped) clears state and permanently fences the instance.
Reconstruction starts empty with a new volatile epoch; rebuild it from full
upstream inputs. There is no durable storage, replay, snapshot-follow or
bootstrap capability.
