---
name: source-plan-executor
description: Executes implementation plans for data source and bootstrap components in Drasi.
---

# source-plan-executor

Execute an approved `source-planner` plan end-to-end:
1. Implement `Source` (and optional `BootstrapProvider`) delegating lifecycle, sequencing, and subscriptions to `SourceBase` (`apply_subscription_settings` / `subscribe_with_bootstrap`, `dispatch_event`, millisecond `effective_from`).
2. Wire plugin descriptor (`ConfigValue<T>`, `DtoMapper`, `with_auto_start(auto_start)`, `base.set_raw_config(config_json.clone())`), `bylaw.toml` selectors, and `#[cfg(feature = "dynamic-plugin")] export_plugin!`.
3. Run unit tests, `#[ignore]` integration tests (INSERT/UPDATE/DELETE verified end-to-end), `cargo run -p xtask -- check-workspace-contracts`, `cargo fmt -- --check`, and `clippy`. Remove any temporary POC directories.
