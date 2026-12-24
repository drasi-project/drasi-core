# TLA+ Durability Specifications & Trace Validation

Formal TLA+ models and Rust-to-TLA+ trace validation for `drasi-core`'s durability and crash-recovery protocols, checked with [TLC](https://github.com/tlaplus/tlaplus).

## Specifications

| Spec | Config | What it checks |
|---|---|---|
| `DurabilityProtocol.tla` | `DurabilityProtocolStrict.cfg` | Source WAL (`RejectIncoming`) → Query atomic `SessionGuard` (index + checkpoint + outbox + live results) → Reaction `StateStoreProvider` checkpoint under `Strict` recovery. Verifies zero silent data loss, no WAL gaps, atomic commits, and at-least-once reaction delivery. |
| `DurabilityProtocol.tla` | `DurabilityProtocolAutoReset.cfg` | Same pipeline under `OverwriteOldest` WAL eviction + `AutoReset` recovery. Verifies two-phase crash-safe reset (`output_reset_in_progress_hash`), generation monotonicity, and snapshot hydration without cross-generation confusion. |
| `MultiQueryWalPruning.tla` | `MultiQueryWalPruning.cfg` | Multi-query WAL pruning, replay, bootstrap, stop/start, and crash recovery. Verifies empty-WAL gap detection, startup prune fencing, unconfirmed/bootstrapping subscriber protection, early `position_handle` seeding, and stopped-query checkpoint protection. |
| `SessionAtomicity.tla` | `SessionAtomicity.cfg` | Nested `SessionControl` / `SessionGuard` depth tracking and Garnet's `WriteBuffer` (`DEL` + `cleared_keys` + `MULTI/EXEC` flush vs. rollback). Proves read-your-own-writes and atomic commit/rollback equivalence to a reference op log. |
| `DurabilityTrace.tla` | `DurabilityTrace.cfg` | **Trace validation**: replays NDJSON execution traces emitted by real Rust integration tests (`lib-integration-tests/tests/tla_trace_validation.rs`) running `DrasiLib` + `RedbWalProvider` + `RocksDbIndexProvider` + `RedbStateStoreProvider`, proving real Rust executions conform to `DurabilityProtocol.tla`. |

## Running Locally

Both runner scripts download and SHA-256 verify pinned `tla2tools.jar` (`v1.8.0`) and `CommunityModules-deps.jar` (`202612012002`) into `specs/tla/.cache/`. They use local `java` if installed or automatically fall back to Docker (`eclipse-temurin:21-jre-alpine`).

**Windows (PowerShell):**
```powershell
# Exhaustive model checking of the TLA+ specs
.\specs\tla\run-tlc.ps1

# End-to-end Rust trace generation + TLC trace validation (plus negative check)
.\specs\tla\run-tlc.ps1 -ValidateRustTraces

# Validate a specific NDJSON trace file
.\specs\tla\run-tlc.ps1 -TraceFile specs\tla\traces\strict_crash.ndjson
```

**Linux / macOS:**
```bash
bash specs/tla/run-tlc.sh
bash specs/tla/run-tlc.sh --validate-rust-traces
bash specs/tla/run-tlc.sh --trace specs/tla/traces/strict_crash.ndjson
```

## CI

`.github/workflows/tla-check.yml` runs two jobs on PRs touching `specs/tla/**` or durability-critical modules:
1. **`tlc-model-check`**: exhaustive bounded model checking of all TLA+ specs.
2. **`tlc-trace-validation`**: compiles and runs `lib-integration-tests/tests/tla_trace_validation.rs` to record real multi-process crash-recovery traces and validates every emitted trace (plus a negative violation sanity check) with TLC.
