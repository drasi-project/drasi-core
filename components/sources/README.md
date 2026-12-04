# Source Plugin Contract

Authoritative trait signatures and helpers live in `drasi_lib::sources::{Source, base::SourceBase}` and `drasi_plugin_sdk`. This file records non-type behavioral invariants:

- **Lifecycle & sequencing**: Spawn background tasks and bind ingress ports before setting `ComponentStatus::Running` (set `Error` on bind/fatal failure). Clear channel-mode dispatchers on `stop()`. Every live `SourceEventWrapper` requires a strictly monotonic `sequence` (`SourceBase::next_sequence()`).
- **Replay & checkpoints**: `supports_replay()` defaults to `true`; override to `false` for volatile/push-only sources. Replay-capable sources must register a `PositionComparator` before streaming, attach `source_position` (<64 KB), honor `settings.resume_from` without re-bootstrapping, and return `SourceError::PositionUnavailable` when a requested cursor has expired.
- **Upstream commits/pruning**: Only advance upstream offsets or prune local WAL entries up to the minimum confirmed subscriber sequence reported through position handles.
- **Descriptor persistence**: Forward `auto_start` to the builder and call `source.base.set_raw_config(config_json.clone())` so `properties()` preserves `ConfigValue` secret/env references on snapshot save.
