---
name: source-planner
description: Workflow import for plan-source.
disable-model-invocation: true
---

Create an implementation plan for the requested Drasi source and optional bootstrapper: verify target SDK capabilities with a temporary runnable POC, reuse `IdentityProvider` (`lib/src/identity/`, `components/identity/`), specify replay (`supports_replay`, `source_position`, `PositionComparator`, `resume_from`, `SourceError::PositionUnavailable`), and define unit + `#[ignore]` integration tests.
