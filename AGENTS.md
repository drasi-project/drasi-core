# drasi-core

Rust workspace for Drasi continuous graph queries (`core/`, `query-*`, `functions-*`, `lib/`, `components/`, `shared-tests/`).

- Lint: `make clippy` (never `cargo clippy --all-features`), `cargo fmt -- --check`
- Test: `cargo run -p xtask -- check-workspace-contracts` and targeted `cargo test -p <crate>`
- Commits/PRs: `git commit -s` (DCO), conventional commit titles; never hand-edit `CHANGELOG.md` or crate versions
