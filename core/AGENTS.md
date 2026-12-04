# core (`drasi-core`)

- Behavioral query/index conformance lives in `shared-tests` (`cargo test -p shared-tests`); `cargo test -p drasi-core` runs unit tests only.
- Persisted index/grouping format changes do not auto-migrate on upgrade; require an explicit state rebuild rather than silent fallback.
