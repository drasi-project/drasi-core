// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The graph definition corpus (`documents/`; specification 10.2).
//!
//! - Tier 1: every document loads and matches the definition schema.
//! - Tier 2: every document whose kinds the test host registers compiles,
//!   and together these documents use every field of the schema.
//! - Tier 3: a fixed set seeds an instance and runs.
//! - Laws: tier 2 round-trips through export (6.4).
//! - Diff: the configuration change (7.3) of every pair of tier 2 states,
//!   of single-edit variants of each document, and of each document's
//!   export compiled against its state.
//! - Reconcile: every variant of each tier 2 document applied to a built
//!   instance and back, and a random walk of variants; the controller's
//!   executed mutations correspond to the change, in the order of 7.7, and
//!   the instance converges (7.7); a process that crashes between a commit
//!   and its reconciliation, or before a directive's completion is
//!   recorded, is recovered from its redb store.
//! - Refusals: each invalid document is refused at exactly the document
//!   locations it names.
//! - Plugin checks: plugins' own rules refuse a preview and an apply.
//! - Check points: the Host's plugins at a start and at binding (5.5).

mod check_points;
mod corpus;
mod coverage;
mod diff;
mod host;
mod laws;
mod plugin_checks;
mod reconcile;
mod reconcile_crash;
mod refusals;
mod run;
mod stand_ins;
mod tiers;
