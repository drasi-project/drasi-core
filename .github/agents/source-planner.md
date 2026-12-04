---
name: source-planner
description: Creates implementation plans for new data source and bootstrap components in Drasi.
---

# source-planner

Produce an implementation plan for the requested Drasi source and optional bootstrapper without modifying production code:
1. Verify target SDK/protocol capabilities with a minimal runnable POC under `./temp/<name>-poc/` and clean it up before finishing.
2. Specify graph mapping (`ElementReference`, labels, millisecond `effective_from`), `IdentityProvider` reuse (`lib/src/identity/`, `components/identity/`), and replay design (`supports_replay()`, `source_position` encoding, `PositionComparator`, `resume_from`, `SourceError::PositionUnavailable`, `BootstrapResult.source_position`).
3. Define unit tests and a real integration test (`#[ignore]` + `testcontainers` for external systems, or local client harness for protocol/local ingress).
