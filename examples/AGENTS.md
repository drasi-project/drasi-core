# examples

Runnable demonstrations. Two different build models live side by side here.

- examples/ is the only examples folder. The workspace member at examples/query (package `drasi-examples`) builds every workspace example: the query-engine demos in examples/query and the DrasiLib demos in examples/runtime (declared with `path = "../runtime/<name>.rs"`); CI builds and lints them. Run one from the repo root with `cargo run -p drasi-examples --example <name>`. The package appears in BOTH `members` and `exclude` of the root Cargo.toml - members wins and the exclude entry is inert for it (`publish = false` is what blocks publishing); leave the dual listing alone
- Benchmarks and soak measurements are not examples: DrasiLib's live in lib/benches (`cargo bench -p drasi-lib --bench <name> -- <args>`)
- examples/lib/* crates (including the observability demo) are standalone: each has an empty `[workspace]` table and ../../../ path deps, and CI never builds them - after changing drasi-lib or component APIs, build each affected example in its own directory or breakage stays silent
- New examples/lib crates must include the empty `[workspace]` table (or be added to the root Cargo.toml `exclude` list), or cargo commands run inside that example's directory fail with "current package believes it's in a workspace when it's not"
- Nothing under examples/ is published
- Standalone examples use plugins linked statically: `PluginLibrary::from_definition(<crate>::plugin()?)` then `register_factories` into a `FactoryRegistry` passed to `DrasiLibBuilder::with_component_factories`, and the query plugin through `PluginLibrary::from_definition(...).query_factory()`. Use DrasiLib's built-in `drasi_lib::application` components for in-process input, output and initial data; never legacy source, reaction or bootstrap crates
- Examples of legacy-only component families live in components/legacy/examples (outside the build, reference only)
