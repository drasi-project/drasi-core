# Bridge reaction

`drasi-reaction-bridge` is the plugin exporting the `drasi.bridge/reaction`
factory (implementation `"1"`, configuration `1`) and its `BridgeReaction`
(`PluginReaction`). It consumes the standard graph schema on `in`.

Link it statically through the host SDK, or load the library built with the
`dynamic-plugin` feature (`libdrasi_reaction_bridge`):

```rust,ignore
PluginLibrary::from_definition(drasi_reaction_bridge::plugin()?)?
    .register_factories(&mut registry)?;
```

The [shared bridge contract](../../bridge-common) covers configuration, volatile
versus durable acceptance, sender mapping recovery, namespace preservation,
transports, TLS, explicit cuts and cleanup. The reaction has no `stream`
setting: it declares `binds_inputs` and reads exactly one input connection,
whose stream it sends. The durable profile requires
`mappingDirectory`: the sender's mapping file is saved before first
transmission, and a receiver receipt proves admission, never downstream
completion or whole-graph drain. The `tls` configuration key carries the client
identity for the `tls` transport.

The sender completes an input as `Handled` in both profiles, once the receiver
has admitted it. It declares what it requires, so the graph checks it when the
edge is bound: a durable sender keys its mapping on the producer's durable
identity and requires `exactlyOnceDelivery` of its input, so a volatile or
unidentified producer is refused at wiring (the sender node carries a
terminal binding failure). Its mapping file is its own state, so it provides
`persistence`, and the file is named after its instance, graph and component
ID, so it requires `stableComponentIds`. A volatile sender claims nothing and
declares an unkeyed input. Every setting of the link contract, and
`mappingDirectory`, is a `state` change (a mapping refuses another contract);
`transport`, `tls` and `onPermanentFailure` are `runtime`.

Its input is a snapshot input: at each start a volatile sender receives the
producer's current contents, keeps them current with each change the receiver
takes, and sends them at the start of each receiver session, before any
change (see [Starting state](../../bridge-common/README.md#starting-state)).
A durable sender's input asks for no starting state, and it refuses one.

One worker checks the idle link every 250 ms, so a receiver that started
again gets the contents without waiting for a change. Pause stops the checks
(the Host calls no `handle` while paused) and Resume restarts them. Stop ends
the worker, then releases the connection and the mapping lock. Erasing
disposal removes the durable mapping file idempotently.

A refused or interrupted attempt (for example `Busy` from a paused receiver)
is retried until the input's `limits.retryBudgetMs` (default 120 s) runs out,
with jittered exponential backoff from `retryDelayMs` up to 5 s (see the
[shared bridge contract](../../bridge-common)), so a receiver paused for less
than the budget delays the input instead of failing it. There is no attempt
count; `retryAttempts` is refused. The Host dropping `handle` (an aborting Stop
or its deadline) ends a retry wait at once; a draining Stop waits at most for
the rest of the budget.

Delivery failures follow the shared
[delivery-failure model](../REACTION-GUIDE.md#delivery-failures):
`Busy`, `Closed`, `AcceptanceUnknown` and `StaleGeneration` are transient; a
receiver that rejects the input (`Invalid`, `Incompatible`) is permanent and
follows `onPermanentFailure`; lost, conflicting or expired link state ends the
activation (the node fails).
