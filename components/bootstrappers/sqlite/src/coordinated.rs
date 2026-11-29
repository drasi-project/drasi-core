// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The coordinated provider is opened from the paired journal source's
//! coordinator, which snapshots with the source's own path, tables and keys.
//! It takes no configuration: the graph pairs it with the source whose
//! bootstrap input it is connected to, and refuses that edge unless the
//! source declares the same coordination protocol (a journal source with
//! `coordinatedSnapshot: true`).

use drasi_contracts::ImplementationIdentity;
use drasi_plugin_sdk::PairedBootstrapFactory;
use drasi_sqlite_common::execution::coordination_protocol;

pub const COORDINATED_BOOTSTRAP: &str = "drasi.sqlite/coordinated-bootstrap";

/// The provider paired with a `drasi.sqlite/replay-transactions` source.
pub fn coordinated_factory() -> PairedBootstrapFactory {
    PairedBootstrapFactory::new(
        ImplementationIdentity::try_new(COORDINATED_BOOTSTRAP, "1")
            .expect("constant implementation"),
        coordination_protocol(),
    )
}
