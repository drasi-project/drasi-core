# ComputationGraph components

The catalogue of every plugin and kind in this repository, with its role,
ports, configuration and standard, is the
[plugin catalogue](../docs/reference/plugins.md). This page says how to build
and load one plugin.

Components are organized by role, with one component or bootstrap-provider
family and role per crate. Build and load only the components your solution
uses; there is no bundle. Each plugin depends on `drasi-plugin-sdk` alone;
`make check-plugin-dependencies` checks every plugin library independently,
including its build dependencies.

## Build just one plugin

From the `drasi-core` workspace:

```sh
cargo build -p drasi-reaction-sse --features dynamic-plugin
```

Load `target/debug/libdrasi_reaction_sse.dylib` on macOS,
`libdrasi_reaction_sse.so` on Linux, or `drasi_reaction_sse.dll` on
Windows. This library exposes **only** `drasi.network/sse-reaction`; it does not
register HTTP/gRPC sources or reactions. Its dependency graph does not require their
component crates, gRPC, protobuf generation, `protoc`, `drasi-lib`, or the query
engine and query-language parsers.

Use the same command with another dynamic component's package name. Without
`dynamic-plugin`, its Rust `plugin()` definition is available without exporting
the C entrypoint. Pass that definition to
`drasi_host_sdk::plugins::PluginLibrary::from_definition(...)` to register the
same validated processing/bootstrap factories without loading a library file.
The index providers are the exception: they link statically only, from
`provider::plugin()`.

For contributors, `make build-test-plugins` builds every separate plugin
library and the test fixtures, and `make build-plugins` (or
`build-plugins-release`) builds every plugin. These are build conveniences,
not bundles. `make list-plugins` lists the plugin crates the build
discovers from their `[package.metadata.drasi-plugin]` declarations.
Bootstrap-only libraries expose factories through the bootstrap extension, not
a dummy entry in the processing-component list.
