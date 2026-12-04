// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#![deny(unused)]

//! Query-component behavior shared by the query plugin and DrasiLib's query APIs.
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
mod configuration;
mod definition;
mod execution;
mod publication;
pub mod query_output;
pub mod query_state;
mod recovery;
mod scheduling;

pub use configuration::{
    parser, query_builder, query_execution_fields, query_execution_settings, query_input_scope,
    query_input_scopes, validate_middleware_configs, QueryExecutionSettingsExt, QueryInputScopes,
    QUERY_EXECUTION_FIELDS,
};
pub use definition::{
    query_descriptor, ContinuousQueryDefinition, QUERY_BOOTSTRAP_INPUT_PORT,
    QUERY_BOOTSTRAP_OUTPUT_PORT,
};
pub use execution::{
    prepare_query_input, project_due_query_output, PreparedQueryInput, QueryOperation,
};
pub use publication::{
    query_reset_key, QueryPublicationCheckpoint, QueryResetMarker, PENDING_QUERY_OUTPUT,
};
pub use query_output::{QueryOutputProvider, QueryOutputView, QUERY_OUTPUT_PORT};
pub use query_state::{
    QueryHistoryError, QueryOutputHead, QueryOutputOwner, QueryOutputState, QueryPublicationGuard,
    QueryRecoveryView, QueryResultSnapshot, QueryResults,
};
pub use recovery::{
    pending_query_outputs, should_reset_query_error, validate_query_recovery,
    validate_query_reset_owner,
};
pub use scheduling::FutureWakeup;
