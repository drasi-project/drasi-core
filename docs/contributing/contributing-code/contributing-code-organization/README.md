# Repository Organization

| Path | Role |
|---|---|
| `core/` | Continuous query evaluation engine and core graph/diff models |
| `query-ast/`, `query-cypher/`, `query-gql/` | Shared query AST and openCypher / ISO GQL 39075 parsers |
| `functions-cypher/`, `functions-gql/` | Language-specific function name bindings over `core` implementations |
| `lib/`, `lib-integration-tests/` | Embedded `DrasiLib` runtime (`Sources -> Queries -> Reactions`) and cross-plugin E2E tests |
| `middleware/` | Inbound change-stream transforms (`decoder`, `parse_json`, `promote`, `relabel`, `jq`) |
| `components/` | Sources, bootstrappers, reactions, indexes (`rocksdb`, `garnet`), state stores, WALs, identity, secret stores, and `ffi-primitives` / `plugin-sdk` / `host-sdk` |
| `shared-tests/` | Cross-backend query and recovery conformance suite |
| `xtask/` | Plugin build/publish tooling and mechanical workspace contract checks |
| `examples/` | Workspace query demos (`examples/query`) and standalone `DrasiLib` apps (`examples/lib/*`) |
