// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Test-only in-process adapters over the shared MySQL protocol engine.
//!
//! These drive the engine (`drasi_mysql_common::replication`) directly as DrasiLib
//! components, so the live tests can exercise engine behaviour without a
//! graph. They are not product API: graphs build MySQL sources from the
//! plugin's declared factories (`drasi_source_mysql::plugin`).

mod snapshot;
mod source;
pub use snapshot::MySqlSnapshot;
pub use source::MySqlSource;

#[allow(dead_code)]
pub mod lifecycle_ctx {
    use drasi_lib::computation::v1::{CancellationToken, OperationScope};
    pub use drasi_lib::test_support::lifecycle_contexts::*;

    /// Keeps a context alive for futures that outlive the calling statement.
    pub fn held<T>(value: T) -> &'static T {
        Box::leak(Box::new(value))
    }
    pub fn scope() -> OperationScope {
        OperationScope::new("test", "component", 1, None, CancellationToken::new())
    }
}
