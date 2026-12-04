# drasi-core

Rust workspace for Drasi continuous Cypher/GQL graph queries. Published crates, `cdylib` plugin FFI layouts, and persisted index/checkpoint formats are compatibility surfaces consumed by `drasi-server` and `drasi-platform`.

## Verification & workflow
- Lint: `make clippy` (never `cargo clippy --all-features` — `bundled-jq` has a flaky C source build) and `cargo fmt -- --check`
- Test: `make test` (or targeted `cargo test -p <crate>` plus `cargo run -p xtask -- check-workspace-contracts`)
- Commits & releases: sign off commits (`git commit -s`); PR titles use conventional commits (`fix:`/`feat:` patch pre-1.0, `feat!:` minor); never hand-edit `CHANGELOG.md` or crate versions (`release-plz` owns both)
- Query functions: implement once in `core/src/evaluation/functions/` and register bindings in both `functions-cypher` and `functions-gql`
