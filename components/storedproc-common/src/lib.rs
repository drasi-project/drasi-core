// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The destination-cursor delivery protocol of the stored-procedure
//! reactions (PostgreSQL, MySQL, SQL Server), implemented once.
//!
//! * [`cursor`]: the format-4 cursor row, its owner digest, the progress and
//!   dead-letter table names and the pure per-operation decision.
//! * [`driver`]: the per-operation transaction over a database
//!   [`driver::Session`], the commit-outcome and transaction-control rules,
//!   the single retry model and the atomic skip of the declared
//!   `onPermanentFailure: skip` policy.
//! * [`context`]: the template context (including `deliveryId`).
//! * [`commands`]: the command templates, compiled once with the database's
//!   placeholder.
//! * [`reaction`]: the reaction itself, implemented once over a database
//!   [`reaction::StoredProcBackend`]: factory, update planning, lifecycle,
//!   erase and delivery.
//! * [`settings`]: configuration rules every reaction applies the same way.
//! * [`update`]: the update rules every reaction applies before it classifies
//!   its fields (graph identity, outputs, reconstruction directive).
//!
//! Each database implements only its `Session` (SQL and error
//! classification), its configuration, login and connector, and the
//! conversion of bound values.
#![warn(unreachable_pub)]
// No panics in library code (see the root AGENTS.md); test code is exempt.
#![cfg_attr(
    not(test),
    warn(
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::undocumented_unsafe_blocks,
        clippy::print_stderr
    )
)]
pub mod commands;
pub mod context;
pub mod cursor;
pub mod driver;
pub mod reaction;
pub mod settings;
pub mod update;

#[cfg(any(test, feature = "conformance"))]
#[allow(clippy::expect_used)] // Test support: a broken fixture should fail the test loudly.
pub mod conformance;

pub use commands::{Commands, RenderError};
pub use context::OperationContext;
pub use cursor::{owner, CursorError, CursorRow, Position, ProgressTable, PROGRESS_FORMAT_VERSION};
pub use driver::{
    CommitError, Connector, Delivery, ErrorClass, EscapedEffect, Outcome, Session, SessionLost,
    TransactionEnded,
};
pub use reaction::{Settings, StoredProcBackend, StoredProcReaction, StoredProcReactionFactory};
