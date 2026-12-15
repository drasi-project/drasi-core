// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The coordinated provider is opened from the paired journal source's
//! coordinator, which snapshots with the source's own path, tables and keys.
//! It takes no configuration: the graph pairs it with the source whose
//! bootstrap input it is connected to, and refuses that edge unless the
//! source declares the same coordination protocol (a journal source with
//! `coordinatedSnapshot: true`).

use drasi_plugin_sdk::PairedBootstrapFactory;
use drasi_sqlite_common::capture::coordination_protocol;

/// Factory kind of the provider paired with a
/// `drasi.source/sqlite-replay-transactions` source.
pub const SQLITE_COORDINATED_BOOTSTRAP: &str = "drasi.bootstrap-provider/sqlite-coordinated";

/// Returns the [`SQLITE_COORDINATED_BOOTSTRAP`] factory, paired with a
/// `drasi.source/sqlite-replay-transactions` source.
pub fn coordinated_factory() -> PairedBootstrapFactory {
    PairedBootstrapFactory::new(SQLITE_COORDINATED_BOOTSTRAP, coordination_protocol())
}
