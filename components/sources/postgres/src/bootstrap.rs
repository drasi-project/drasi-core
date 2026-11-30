// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The source's paired bootstrap: its coordinator opens one provider per
//! query from the source's own identity, stream and settings, so a provider
//! can only create slots under this source's managed prefix and only read
//! the publication this source streams. The bootstrap library's paired
//! factories (`drasi.postgres/coordinated-bootstrap`, ...) take no
//! configuration; the graph pairs them with this source through the
//! declared coordination protocol.

pub(crate) mod catch_up;
pub(crate) mod coordinator;
pub(crate) mod snapshot;

pub use snapshot::PostgresSnapshot;

use crate::config::Mode;
use drasi_contracts::{BootstrapCoordination, BootstrapProtocol};
use drasi_postgres_common::replication::coordination;

/// The coordination protocol of a source in `mode`.
pub fn protocol(mode: Mode) -> BootstrapProtocol {
    coordination::protocol(match mode {
        Mode::Transactions => coordination::COORDINATED_TRANSACTIONS,
        Mode::Rows => coordination::COORDINATED_ROWS,
    })
}

/// The source's coordination offer, if any. A source offers it only with
/// `coordinatedSnapshot: true`, and then requires it: it starts from the
/// slot its paired provider hands over. Its paired providers also catch a
/// returning subscriber up, from a temporary copy of that slot.
pub fn offer(mode: Mode, coordinated_snapshot: bool) -> Option<BootstrapCoordination> {
    coordinated_snapshot.then(|| BootstrapCoordination {
        protocol: protocol(mode),
        required: true,
        catch_up: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_offer_coordination_only_when_configured() {
        for mode in [Mode::Transactions, Mode::Rows] {
            assert_eq!(offer(mode, false), None);
            let offered = offer(mode, true).expect("offered");
            assert!(
                offered.required,
                "a coordinated source requires its provider"
            );
            assert!(offered.catch_up, "its provider catches subscribers up");
            assert_eq!(offered.protocol, protocol(mode));
        }
        assert_ne!(
            protocol(Mode::Transactions),
            protocol(Mode::Rows),
            "each mode pairs with its own provider"
        );
    }
}
