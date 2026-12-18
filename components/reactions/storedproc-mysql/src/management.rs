// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Update planning for `drasi.reaction/mysql-storedproc`.
//!
//! * Pause (in place): everything read per operation or per connect —
//!   `routes`, `defaultTemplate`, `commandTimeoutMs`, `connectTimeoutMs`,
//!   `shutdownTimeoutMs` and `maxStreams`.
//! * Stop (restart): the login and transport — `user`, `password`,
//!   `sslMode`, `allowRemotePlaintext`, `tlsCaPem`, `tlsClientCertificatePem`,
//!   `tlsClientPrivateKeyPem` and `maxProtocolBytes`.
//! * Replace: output aliases, the incoming edges, `deliveryGuarantee` and
//!   `onPermanentFailure` (both are declared in the description the graph
//!   checks).
//! * Unsupported: `host`, `port`, `database`, `progressTable` and the graph
//!   identity. They locate the destination cursor (the graph identity names
//!   its owner): moving it would drop the receipt of an operation in flight
//!   (a possible duplicate) and orphan this owner's rows, which no Dispose
//!   would ever erase. Remove the component (Erase) and add it again to
//!   change them, which makes the break explicit.
//!
//! The graph identity, the proposed outputs and a reconstruction directive
//! are checked by the rules every stored-procedure reaction shares
//! (`drasi_storedproc_common::update`); each configuration is parsed with its
//! own activation-credential binding.

use crate::{backend::MySql, config::MySqlStoredProcReactionConfig};
use anyhow::Result;
use drasi_network_common::client_tls::ClientTls;
use drasi_plugin_sdk::{
    lifecycle::{Assessment, UpdateBoundary},
    update_planning::BoundaryPlanner,
    wire::UpdateRequest,
};

/// Classifies the MySQL fields: the login and transport (Stop) and the
/// routes (Pause). The shared rules (`drasi_storedproc_common::reaction::plan`)
/// classify the cursor identity, the edges, the guarantees, `maxStreams`
/// and the timeouts.
pub(crate) fn fields(
    planner: &mut BoundaryPlanner,
    c: &MySqlStoredProcReactionConfig,
    p: &MySqlStoredProcReactionConfig,
) {
    use UpdateBoundary::*;
    planner.field("user", c.user != p.user, Stop);
    planner.field("password", c.password != p.password, Stop);
    planner.field("sslMode", c.ssl_mode != p.ssl_mode, Stop);
    planner.field(
        "allowRemotePlaintext",
        c.allow_remote_plaintext != p.allow_remote_plaintext,
        Stop,
    );
    for (field, changed) in ClientTls::changes(&c.client_tls(), &p.client_tls()) {
        planner.field(field, changed, Stop);
    }
    planner.field(
        "maxProtocolBytes",
        c.max_protocol_bytes != p.max_protocol_bytes,
        Stop,
    );
    planner.field("routes", c.routes != p.routes, Pause);
    planner.field(
        "defaultTemplate",
        c.default_template != p.default_template,
        Pause,
    );
}

/// Classifies each changed field by the weakest safe boundary.
pub fn plan(
    current: &MySqlStoredProcReactionConfig,
    proposed: &MySqlStoredProcReactionConfig,
    inputs_changed: bool,
) -> Assessment {
    drasi_storedproc_common::reaction::plan::<MySql>(current, proposed, inputs_changed)
}

/// Assesses an update without side effects; the factory and the live
/// instance both use it. The proposed
/// configuration must be valid for the proposed incoming edges.
pub fn assess(request: &UpdateRequest) -> Result<Assessment> {
    drasi_storedproc_common::update::assess::<MySql>(request)
}
