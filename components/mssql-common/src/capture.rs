// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The SQL Server CDC engine shared by the source and its
//! bootstrap providers: flat settings, catalog and binding, value mapping,
//! bounded paging over a [`CdcSession`], snapshots and owned barrier
//! markers.

pub mod catalog;
pub mod catch_up;
mod cursor;
pub mod definition;
mod engine;
pub mod error;
pub mod identifiers;
pub mod markers;
#[cfg(any(test, feature = "test-support"))]
#[allow(clippy::expect_used)] // Test support: a broken fixture should fail the test loudly.
pub mod memory;
pub mod paging;
pub mod provider;
pub mod session;
pub mod settings;
mod snapshot;
pub mod sql_session;
pub mod values;
mod work;

pub use catalog::{describe_schema, Catalog, Column, Table};
pub use cursor::{Cursor, CursorComparator};
pub use engine::{element, element_size, Change, Poll};
pub use identifiers::{quoted, TableName};
pub use paging::{PageLimits, Poller};
pub use session::{CdcConnector, CdcSession};
pub use settings::{CdcSettings, StartPosition, TableKey};
pub use snapshot::{io_timeout, start_snapshot, stop_deadline, SnapshotRows, SnapshotRun};
pub use sql_session::{TiberiusConnector, TiberiusSession};
pub use work::Work;

/// Source/bootstrap coordination protocol shared by the SQL Server
/// source (which declares and implements it when it owns a barrier table)
/// and the bootstrap library (whose paired factory requires it).
pub mod coordination {
    use drasi_contracts::BootstrapProtocol;

    /// `drasi.source/mssql-changes` with `barrierTable` and `drasi.bootstrap-provider/mssql-coordinated`.
    pub const PROTOCOL_MSSQL_COORDINATED_CHANGES: &str = "drasi.protocol.mssql.coordinated-changes";
    /// Version of the protocol.
    pub const VERSION: u32 = 1;

    pub fn protocol() -> BootstrapProtocol {
        BootstrapProtocol::new(PROTOCOL_MSSQL_COORDINATED_CHANGES, VERSION)
    }
}
