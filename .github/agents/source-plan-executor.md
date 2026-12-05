---
name: source-plan-executor
description: Workflow import for implement-source.
disable-model-invocation: true
---

Execute the approved source plan: delegate lifecycle/sequencing/subscriptions to `SourceBase`, wire `ConfigValue<T>` descriptor (`with_auto_start(auto_start)`, `set_raw_config`), update `bylaw.toml`, gate `export_plugin!` behind `dynamic-plugin`, and verify unit tests, `#[ignore]` integration tests, `cargo run -p xtask -- check-workspace-contracts`, `cargo fmt -- --check`, and `make clippy`.
