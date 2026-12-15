// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Source/bootstrap coordination protocols shared by the PostgreSQL
//! source (which declares and implements them) and the bootstrap library
//! (whose paired factories require them). The graph refuses a paired
//! provider on a source that does not declare the same protocol.

use drasi_contracts::BootstrapProtocol;

/// `drasi.source/postgres-transactions` with `coordinatedSnapshot: true` and
/// `drasi.bootstrap-provider/postgres-coordinated`.
pub const PROTOCOL_POSTGRES_COORDINATED_TRANSACTIONS: &str =
    "drasi.protocol.postgres.coordinated-transactions";
/// `drasi.source/postgres-changes` with `coordinatedSnapshot: true` and
/// `drasi.bootstrap-provider/postgres-coordinated-changes`.
pub const PROTOCOL_POSTGRES_COORDINATED_CHANGES: &str =
    "drasi.protocol.postgres.coordinated-changes";
/// Version of every PostgreSQL coordination protocol.
pub const VERSION: u32 = 1;

/// The versioned protocol named `name` (one of the constants above).
pub fn protocol(name: &str) -> BootstrapProtocol {
    BootstrapProtocol::new(name, VERSION)
}
