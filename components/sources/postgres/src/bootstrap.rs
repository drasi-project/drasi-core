// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The source's paired bootstrap: its coordinator opens one provider per
//! query from the source's own identity, stream and settings, so a provider
//! can only create slots under this source's managed prefix and only read
//! the publication this source streams. The bootstrap library's paired
//! factories (`drasi.bootstrap-provider/postgres-coordinated`, ...) take no
//! configuration; the graph pairs them with this source through the
//! declared coordination protocol.

pub(crate) mod catch_up;
pub(crate) mod snapshot;

pub use snapshot::PostgresCoordinatedBootstrap;

use crate::config::Mode;
use drasi_plugin_sdk::contracts::{BootstrapCoordination, BootstrapProtocol};
use drasi_postgres_common::capture::coordination;

/// Returns the coordination protocol of a source in `mode`.
pub fn protocol(mode: Mode) -> BootstrapProtocol {
    coordination::protocol(match mode {
        Mode::Transactions => coordination::PROTOCOL_POSTGRES_COORDINATED_TRANSACTIONS,
        Mode::Changes => coordination::PROTOCOL_POSTGRES_COORDINATED_CHANGES,
    })
}

/// Returns the source's coordination offer. Its paired providers catch a returning
/// subscriber up from a temporary copy of the source's slot. With
/// `coordinatedSnapshot: true` the source also requires them: it starts
/// from the slot its paired provider hands over. Without it, a new
/// subscriber takes no snapshot and starts with the live stream.
pub fn offer(mode: Mode, coordinated_snapshot: bool) -> Option<BootstrapCoordination> {
    Some(BootstrapCoordination {
        protocol: protocol(mode),
        required: coordinated_snapshot,
        catch_up: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_offer_catch_up_and_require_their_provider_only_when_coordinated() {
        for mode in [Mode::Transactions, Mode::Changes] {
            let live = offer(mode, false).expect("offered");
            assert!(!live.required && live.catch_up, "a live start catches up");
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
            protocol(Mode::Changes),
            "each mode pairs with its own provider"
        );
    }
}
