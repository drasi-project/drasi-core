# Bridge reaction

`drasi-reaction-bridge` provides `drasi.reaction/bridge` (implementation
`"1"`, configuration version `1`): the sending endpoint of an inter-instance
bridge. It sends the graph changes of its one input to a `drasi.source/bridge`
in another DrasiLib instance and completes each input (`Handled`) once the
receiver has admitted it.

Link it statically through the host SDK, or load the library built with the
`dynamic-plugin` feature (`libdrasi_reaction_bridge`):

```rust,ignore
PluginLibrary::from_definition(drasi_reaction_bridge::plugin()?)?
    .register_factories(&mut registry)?;
```

- **[DESIGN.md](DESIGN.md)**: the two profiles, starting state, the link
  keeper, failures, the lifecycle and owned state.
- **[CONFIGURATION.md](CONFIGURATION.md)**: every field, an example and the
  kind's capabilities.
- The [shared bridge contract](../../bridge-common/README.md) covers the link:
  configuration, volatile and durable acceptance, sender mapping recovery,
  namespace preservation, transports, TLS, explicit cuts and cleanup.

The checklist the reaction meets is the [reaction standard](../STANDARD.md);
DESIGN.md names where it departs from it.
