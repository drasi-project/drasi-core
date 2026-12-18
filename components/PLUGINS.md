# ComputationGraph components

The catalogue of every plugin and kind in this repository, with its role,
ports, configuration and standard, is the
[plugin catalogue](../docs/reference/plugins.md). This page says how to build
and load one plugin.

Components are organized by role, with one family and role per crate.
The multi-role `drasi-mock` plugin lives in `components/mock`.
The bridge source and reaction (`components/bridge`, `drasi-bridge`) are not
plugins: they are DrasiLib's internal infrastructure, which hosts link
statically, and no plugin library provides their kinds.
Build and load only the components your solution uses; there is no bundle.

## Plugin dependencies

Plugins use `drasi-plugin-sdk` for Drasi interfaces, messages and values.
Shared protocol, authentication and domain libraries (`*-common` in this
repository) are allowed: related sources, bootstrap providers and reactions
share their external-system implementation rather than copy it.

This is a runtime-isolation rule, not a ban on shared libraries. A plugin
never declares `drasi-lib` or `drasi-host-sdk`, including in development,
build or optional dependencies. Shared helpers must preserve that boundary
and must not introduce those runtime dependencies into a plugin build.
Domain-engine dependencies, such as the Continuous Query evaluator, remain
subject to the role's standard.

`make check-plugin-dependencies` checks every plugin library independently,
including its build dependencies.

## Build just one plugin

From the `drasi-core` workspace:

```sh
cargo build -p drasi-reaction-sse --features dynamic-plugin
```

Load `target/debug/libdrasi_reaction_sse.dylib` on macOS,
`libdrasi_reaction_sse.so` on Linux, or `drasi_reaction_sse.dll` on
Windows. This library exposes **only** `drasi.reaction/sse`; it does not
register HTTP/gRPC sources or reactions. Its dependency graph does not require their
component crates, gRPC, protobuf generation, `protoc`, `drasi-lib`, or the query
engine and query-language parsers.

Use the same command with another dynamic component's package name. Without
`dynamic-plugin`, its Rust `plugin()` definition is available without exporting
the C entrypoint. Pass that definition to
`drasi_host_sdk::plugins::PluginLibrary::from_definition(...)` to register the
same validated processing/bootstrap factories without loading a library file.
The state stores are the exception: they link statically only, from
`provider::plugin()`.

For contributors, `make build-test-plugins` builds every separate plugin
library and the test fixtures, and `make build-plugins` (or
`build-plugins-release`) builds every plugin. These are build conveniences,
not bundles. `make list-plugins` lists the plugin crates the build
discovers from their `[package.metadata.drasi-plugin]` declarations.
Bootstrap-only libraries expose factories through the bootstrap extension, not
a dummy entry in the processing-component list.

## Rebuild published artifacts after taxonomy changes

Packages use full role words: `drasi-bootstrap-provider-*`,
`drasi-continuous-model-*`, `drasi-identity-provider-*` and
`drasi-state-store-*`, alongside sources, reactions and secret stores.
Each dynamic plugin declares its published `name` as its package name without
`drasi-`. Its artifact's `metadata.json` records both `package` and `name`;
OCI annotations use `io.drasi.plugin.name`.

Rebuild artifacts from this checkout; earlier libraries and metadata are not
compatible with the updated host. A local readiness check, without uploading,
is:

```sh
cargo run --locked -p xtask -- list-plugins
cargo run --locked -p xtask -- check-publish-dependency-cycles
cargo run --locked -p xtask -- build-plugins --release
cargo run --locked -p xtask -- publish-plugins --release --dry-run
```

The dry run requires the freshly built binaries and their generated metadata.
Actual publication belongs to the release workflow and requires registry
credentials and package permissions; signed publication additionally requires
cosign and its signing/verification identity. State stores are published as
Rust crates, not dynamic OCI plugins. Test-only plugins remain unpublished.
