# shared-tests - cross-crate conformance suite

Reusable behavioral scenarios and test harnesses consumed as a library by other crates' tests; publish = false, never released. This crate is the effective test suite for the query engine and the state stores (components/state-stores/*) - its expectations are load-bearing far beyond this directory.

## Invisible wiring (nothing enforces this)
- New or changed use_case scenarios must be wired into ALL THREE consumer sites: src/in_memory.rs, components/state-stores/rocksdb/tests/scenario_tests.rs, and components/state-stores/garnet/tests/scenario_tests.rs - miss one and backend coverage silently diverges
- index::output (outbox and live-result row cases) runs from src/in_memory.rs and both state stores' tests/outbox_live_results_tests.rs
- Changing expected results breaks downstream crates: also run the tests of components/state-stores/*
- redis_helpers starts Redis via testcontainers (Docker required); its 5-attempt container retry works around a Docker Desktop port-mapping bug - do not simplify it away
- use_cases and temporal_retrieval target drasi-core query/index conformance
- Never change code, tests or behavior that an accepted design model in lib/spec defines before the model changes (root AGENTS.md, "Design models come first")
