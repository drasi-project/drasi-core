// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Update planning: every configuration field is classified.
//!
//! * Pause (in place): anything read per delivery: `routes`,
//!   `defaultTemplate`, `maxStreams`, `commandTimeoutMs` (the next operation
//!   reconnects with it), `connectTimeoutMs`, `shutdownTimeoutMs`.
//! * Stop (restart): the login and transport: `user`, `password`, `sslMode`,
//!   `allowRemotePlaintext` and the TLS material.
//! * Replace (recreate, data preserved): `outputs`, the incoming edges,
//!   `deliveryGuarantee` and `onPermanentFailure` (both are declared in the
//!   description the graph checks).
//! * Unsupported: `host`, `port`, `database`, `progressTable` and the graph
//!   identity. They locate the destination cursor, so changing them would
//!   move every stream's cursor. Remove the component (Erase) and add a new
//!   one instead.

use crate::{backend::Postgres, config::PostgresStoredProcConfig};
use anyhow::Result;
use drasi_plugin_sdk::{
    lifecycle::{Assessment, UpdateBoundary},
    update_planning::BoundaryPlanner,
    UpdateRequest,
};

/// Classifies the PostgreSQL fields: the login and transport (Stop) and the
/// routes (Pause). The shared rules (`drasi_storedproc_common::sink::plan`)
/// classify the cursor identity, the edges, the guarantees, `maxStreams`
/// and the timeouts.
pub(crate) fn fields(
    planner: &mut BoundaryPlanner,
    c: &PostgresStoredProcConfig,
    p: &PostgresStoredProcConfig,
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
    planner.field("tlsCaPem", c.tls_ca_pem != p.tls_ca_pem, Stop);
    planner.field(
        "tlsClientCertificatePem",
        c.tls_client_certificate_pem != p.tls_client_certificate_pem,
        Stop,
    );
    planner.field(
        "tlsClientPrivateKeyPem",
        c.tls_client_private_key_pem != p.tls_client_private_key_pem,
        Stop,
    );
    planner.field("routes", c.routes != p.routes, Pause);
    planner.field(
        "defaultTemplate",
        c.default_template != p.default_template,
        Pause,
    );
}

/// Classifies every field of `current` against `proposed`.
pub fn plan(
    current: &PostgresStoredProcConfig,
    proposed: &PostgresStoredProcConfig,
    inputs_changed: bool,
) -> Assessment {
    drasi_storedproc_common::sink::plan::<Postgres>(current, proposed, inputs_changed)
}

/// Pure planning used by the factory and the live instance. The proposed
/// configuration must be valid for the proposed incoming edges.
pub fn assess(request: &UpdateRequest) -> Result<Assessment> {
    drasi_storedproc_common::update::assess::<Postgres>(request)
}
