# shared-tests - cross-crate conformance suite

Reusable behavioral scenarios and test harnesses consumed as a library by other crates' tests; publish = false, never released. This crate is the effective test suite for the query engine and the state stores (components/state-stores/*) - its expectations are load-bearing far beyond this directory.

## Invisible wiring (nothing enforces this)
- New or changed use_case scenarios must be wired into ALL THREE consumer sites: src/in_memory.rs, components/state-stores/rocksdb/tests/scenario_tests.rs, and components/state-stores/garnet/tests/scenario_tests.rs - miss one and backend coverage silently diverges. Name it in components/continuous-models/query/tests/use_cases.rs too: a test there fails until each case of src/in_memory.rs is named and counted
- index::future_queue, index::element_index (with the archive) and index::result_index run from src/in_memory.rs, from both state stores' tests/scenario_tests.rs, and without a container from the unit tests of components/state-stores/garnet (src/server_in_memory.rs answers the few server commands that they use)
- index::output (outbox and live-result row cases) runs from src/in_memory.rs and both state stores' tests/outbox_live_results_tests.rs
- graph_log holds the contract of a store of a logged graph (`GraphLogStore`, `GraphLog` in core-types). Every state store that implements it must call each function of the module from its own tests, with an archive enabled; src/graph_log/in_memory.rs does so for the store in memory and for a slow store around it
- Changing expected results breaks downstream crates: also run the tests of components/state-stores/*
- redis_helpers starts Redis via testcontainers (Docker required); its 5-attempt container retry works around a Docker Desktop port-mapping bug - do not simplify it away
- use_cases and temporal_retrieval target drasi-core query/index conformance
- Never change code, tests or behavior that an accepted design model in lib/spec defines before the model changes (root AGENTS.md, "Design models come first")
