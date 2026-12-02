# Bridge sink

`drasi-reaction-bridge` is the plugin exporting the `drasi.bridge/sink`
factory (implementation `"1"`, configuration `1`) and its `BridgeSink`
(`PluginSink`). It consumes the standard graph schema on `in`.

Link it statically through the host SDK, or load the library built with the
`dynamic-plugin` feature (`libdrasi_reaction_bridge`):

```rust,ignore
PluginLibrary::from_definition(drasi_reaction_bridge::plugin()?)?
    .register_factories(&mut registry)?;
```

The [shared bridge contract](../../bridge-common) covers configuration, volatile
versus durable acceptance, sender mapping recovery, namespace preservation,
transports, TLS, explicit cuts and cleanup. The durable profile requires
`mappingDirectory`: the sender's mapping file is saved before first
transmission, and a receiver receipt proves admission, never downstream
completion or whole-graph drain. The `tls` configuration key carries the client
identity for the `tls` transport.

The sender completes an input as `Handled` in both profiles, once the receiver
has admitted it. It declares what it requires, so the graph checks it when the
edge is bound: a durable sender keys its mapping on the producer's durable
identity and declares exactly-once input from a durable producer and a durable
progress, so a volatile or unidentified producer is refused at wiring (the
sender node carries a terminal binding failure). A volatile sender declares an
unkeyed input.

The sink has no worker: Pause and Resume succeed because the Host calls no
`handle` while paused. Stop releases the connection and the mapping lock.
Erasing disposal removes the durable mapping file idempotently.

A refused or interrupted attempt (for example `Busy` from a paused receiver)
is retried within the input's `limits`: at most `retryAttempts` attempts,
with jittered exponential backoff from `retryDelayMs` and no retry after
`retryBudgetMs` (see the [shared bridge contract](../../bridge-common)). The
Host dropping `handle` (an aborting Stop or its deadline) ends a retry wait at
once.

Delivery failures follow the shared
[delivery-failure model](../REACTION-GUIDE.md#delivery-failures):
`Busy`, `Closed`, `AcceptanceUnknown` and `StaleGeneration` are transient; a
receiver that rejects the input (`Invalid`, `Incompatible`) is permanent and
follows `onPermanentFailure`; lost, conflicting or expired link state ends the
activation (the node fails).
