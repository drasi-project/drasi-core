# drasi-core

Rust workspace implementing Drasi continuous queries: Cypher/GQL queries run continuously over graph-shaped change streams and emit result diffs as source data changes, instead of one-shot query results.
Crates publish to crates.io and are consumed by downstream repos (e.g. drasi-platform, drasi-server); drasi-server also loads the plugin cdylibs published from here at runtime. There are no users yet: public APIs, FFI layouts and persisted formats change without backward compatibility, migrations or version increments.

## Layout
- core/ - the query engine; query-ast, query-cypher, query-gql parse to a shared AST; functions-cypher/functions-gql bind language-specific function names
- core-types/ - shared graph/result values and provider descriptions, without an evaluator or query parser
- components/contracts/ - shared messages, encodings and service data for plugins; lib/ owns the graph and its storage
- lib/ - drasi-lib, the embedded runtime (sources -> continuous models -> reactions, in-process)
- components/ - plugins in type folders (sources/, bootstrap-providers/, continuous-models/, reactions/, secret_stores/, identity-providers/, state-stores/), the multi-role mock plugin (mock/), the deterministic test components (testing/), the plugin ABI, contracts and SDK (plugin-abi/, contracts/, plugin-sdk/), host-sdk, instance-host, the inter-instance bridge (bridge/, `drasi-bridge`: DrasiLib's built-in bridge source and reaction, internal infrastructure that hosts link statically, never a plugin), configuration stores (config_stores/), and shared *-common libraries; components/legacy/ keeps the retired legacy plugin crates for reference only (not workspace members, not built or tested, never depended on)
- shared-tests/ - cross-crate conformance suite; lib-integration-tests/ - drasi-lib end-to-end tests that need host-sdk, plugins or stores; query-perf/ - query-engine performance test tool; middleware/ - change-stream transforms; examples/ - runnable demos; typespec/ - core-types.tsp, a hand-kept TypeSpec description of the core-types models
- .github/ - CI plus gh-aw agentic workflows, with agent definitions in .github/agents and agent skills in .github/skills; xtask/ - build/publish tooling that CI drives
- Deeper AGENTS.md files (core/, lib/, lib/spec/, lib/docs/developer-guide/, components/, shared-tests/, examples/) own their subtree's rules - read them before working there
- Documentation has three homes, each with one job: the developer guide (lib/docs/developer-guide/) is the definitive book for building on and extending drasi-lib, plugins of every type included; the technical reference (docs/reference/) holds formats, settings, schemas, capabilities, errors, telemetry, the ABI and the plugin catalogue; the maintainers guide (lib/docs/computation-graph-maintainers-guide.md) explains the internals. Put new material in the home that fits it and link from the others (CW-168)

## Done means (the main CI gates)
- `cargo fmt -- --check` passes
- `make clippy` passes - do NOT use `cargo clippy --all-features` (the bundled-jq feature has a flaky source build); warnings are errors
- `make test` runs the foundational crate gate, shared-library preparation, workspace tests and all Host SDK targets, then the doctests (`make test-doc`). It is also the primary CI command (with `NEXTEST_PROFILE=ci`).
- Tests run under cargo-nextest (`cargo install cargo-nextest --locked`; CI uses `.github/scripts/install-nextest.sh`): one process per test, in parallel. `.config/nextest.toml` holds the serial test groups (each with its reason), slow-test timeouts and the `ci` profile, which never retries a failed test (an intermittent failure is a bug to fix). Put a test that needs a shared fixed resource in a group there instead of serializing the suite; `make test-serial` is a serial libtest run, for ruling out parallelism.
- `make test-host-sdk` prepares matching plugins and runs the same Host SDK targets and doctests as `make test` (with test-support, registry, fetcher and watcher; with otel-context; and without default features).
- Supported additional feature configurations are explicit Cargo commands in `.github/workflows/test.yml` (plus `make test-dynamic-plugins`, which tests each plugin with its own `dynamic-plugin` exports), not custom test profiles. CI also runs the script tests in `.github/scripts/*.test.*`, `python3 lib/docs/developer-guide/check_book.py --test --network`, `make check-publish-cycles` (refuses a versioned dev-dependency cycle between publishable crates), `make check-plugin-dependencies` and `make check-code-names`, which refuses "native", "legacy" and "ordinary" in code (identifiers, file names, strings, scripts) outside comments and `components/legacy/`, and "computation", a `v1` module namespace, "sink" (the output role is "reaction"), "bootstrapper" or "consumer" (the receiver of a connection is a "subscriber") in Rust identifiers, paths and file names (string literals such as persisted format identifiers and prose are allowed), and the continuous model role's retired name (`docs/glossary.md`) in any tracked file outside `components/legacy/`, prose included, and the state store role's earlier names "index plugin", "index backend" and "index provider" (any case; a space, hyphen, underscore or nothing between the words) in code, strings and file names (the query engine's `IndexBackendPlugin` trait and its `index_backend` module are the reviewed exceptions); its reviewed allow-lists are in `ci/check_code_names.py`.
- Container tests are ignored by default and discovered by `.github/workflows/test-integration.yml`. Local runs need a Docker-compatible daemon; this workspace uses Podman. SQL Server and prepared cross-OS peers require their documented explicit configuration.
- No panics in library code: every library crate root carries `#![cfg_attr(not(test), warn(clippy::expect_used, clippy::panic, clippy::unreachable, clippy::todo, clippy::unimplemented, clippy::undocumented_unsafe_blocks, clippy::print_stderr))]` (tests are exempt through `clippy.toml`); `clippy.toml` `disallowed-methods` also refuses chrono's `LocalResult::unwrap`, which `unwrap_used` does not catch (use `single()` and handle `None`), in tests too. Return an error instead; an `expect` that guards a true invariant needs an item-level `#[allow(clippy::expect_used)]` with an `// INVARIANT:` comment, and a constant (`NonZero*::new(N)`) is evaluated in `const { … }`. Every `unsafe` block or impl starts with a `// SAFETY:` comment. Poisoned locks go through `drasi_contracts::sync` (`lock_checked`/`read_checked`/`write_checked` return a typed `Poisoned` error; `*_recover` only where the guarded data stays consistent).
- One module-file style: a module with children is `foo.rs` beside `foo/`, never `foo/mod.rs` (`clippy::mod_module_files`; shared `tests/<dir>/mod.rs` modules of integration tests are exempt), and production code has no `#[path]`. Small unit-test sets may stay inline as `#[cfg(test)] mod tests { … }`; larger ones go in `<module>/tests.rs` or `<module>/tests/<topic>.rs`.
- Keep the root `Cargo.lock` tracked and use `--locked` for reproducible builds and tests.
- Commits are signed off: `git commit -s` (DCO)
- CI additionally gates PRs on: a typos check, cargo-audit, cargo-deny, cross-platform Host SDK plugin tests, and coverage

## Rules automation depends on
- PRs are squash-merged and the PR title is parsed as a conventional commit by release-plz/git-cliff for version bumps and changelogs - pre-1.0, `fix:`/`feat:` bump the patch version and `feat!:` the minor
- Never hand-edit CHANGELOG.md files or crate version numbers - release-plz generates both
- Never add a dependency that installs a `#[global_allocator]` (jemalloc, mimalloc, ...) - cargo-deny CI fails the PR; host and plugin cdylibs must share the System allocator
- External contributors: the PR must link an issue the author is assigned to, or a bot flags it
- Merging the auto-generated release PR publishes to crates.io and pushes cosign-signed plugin OCI images to ghcr.io; released linux-gnu plugins are held to a CI-enforced glibc 2.28 floor, so a dependency bump alone can break the release
- In .github/workflows, *.lock.yml files are COMPILED OUTPUT of the sibling .md gh-aw workflow sources - never edit a .lock.yml; edit the .md and run `gh aw compile` (procedure: .github/workflows/readme.md)

## Build prerequisites
- Rust 1.95.0 is the supported compiler floor and the pinned development toolchain. Workspace members inherit `rust-version.workspace = true`; Clippy uses that manifest policy rather than a separate MSRV.
- Plain `cargo build`/`cargo test` need no libjq (the jq middleware feature is opt-in), but `make clippy` enables it - install system libjq with `JQ_LIB_DIR` set (setup: docs/contributing/); some plugin builds need protobuf-compiler and cmake; optional fmt pre-commit hook: `git config core.hooksPath .githooks`

## Query stack (crates at repo root, no directory of their own)
- query-cypher (openCypher) and query-gql (ISO GQL 39075 - not GraphQL) both compile to the shared AST in query-ast; core evaluates only the AST
- Function implementations live in core; functions-cypher/functions-gql only register language-specific names (sole exception: functions-gql's GQL `cast` wrapper), each for the functions its language offers (functions-gql registers fewer), and core's query builder itself registers the `drasi.*` future functions, and the past functions when an archive index is set, under one name for both languages - implement once in core and register in each language that offers the function
- Parsers read the aggregating-function registry at parse time to build grouping, so registering an aggregating function changes parse results
- Lexical rules are deliberately duplicated between the two PEG grammars - mirror any fix across both
- ORDER BY / LIMIT / SKIP are intentionally unsupported (continuous queries emit diffs, not ordered snapshots) - do not add them
- A continuous query is read-only: both parsers refuse SET and DELETE (the Cypher parser names the clause); never parse a clause the evaluator does not run

## Maintaining these files
- Staleness norm: if your change makes any AGENTS.md line untrue, update that line in the same PR
