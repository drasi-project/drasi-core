// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Update planning: every configuration field is classified.
//!
//! * **InPlace (Pause):** `routes`, `defaultTemplate` (rendered per
//!   operation), `maxStreams`, `shutdownTimeoutMs`, `commandTimeoutMs`,
//!   `connectTimeoutMs` (applied by replacing the idle connection; the next
//!   operation reconnects).
//! * **Restart (Stop):** `user`, `password`, `encryption`,
//!   `trustServerCertificate`, `tlsCaPem`, `hostNameInCertificate`: the
//!   login and transport are established at start.
//! * **Recreate (Replace):** `outputs` and a change to the bound inputs: the
//!   route aliases and delivery streams change, which is not a live update;
//!   `deliveryGuarantee` and `onPermanentFailure`: both are declared
//!   in the description the graph checks.
//! * **Unsupported:** `host`, `port`, `database`, `progressTable` and the
//!   graph identity. They locate the destination cursor (the graph identity
//!   names its owner), so moving it would restart every stream without its
//!   completed prefix (duplicate or refused operations) and leave the old rows
//!   behind. Remove the reaction with Erase and create a new one instead.
//!
//! The graph identity, the proposed outputs and a reconstruction directive
//! are checked by the rules every stored-procedure reaction shares
//! (`drasi_storedproc_common::update`).

use crate::{backend::MsSql, config::MsSqlStoredProcReactionConfig};
use anyhow::Result;
use drasi_plugin_sdk::{
    lifecycle::{Assessment, UpdateBoundary},
    update_planning::BoundaryPlanner,
    wire::UpdateRequest,
};

/// The boundary each field needs, checked by the tests.
#[cfg(test)]
pub(crate) const FIELD_BOUNDARIES: [(&str, Option<UpdateBoundary>); 20] = [
    ("host", None),
    ("port", None),
    ("database", None),
    ("user", Some(UpdateBoundary::Stop)),
    ("password", Some(UpdateBoundary::Stop)),
    ("encryption", Some(UpdateBoundary::Stop)),
    ("trustServerCertificate", Some(UpdateBoundary::Stop)),
    ("tlsCaPem", Some(UpdateBoundary::Stop)),
    ("hostNameInCertificate", Some(UpdateBoundary::Stop)),
    ("progressTable", None),
    ("maxStreams", Some(UpdateBoundary::Pause)),
    ("deliveryGuarantee", Some(UpdateBoundary::Replace)),
    ("onPermanentFailure", Some(UpdateBoundary::Replace)),
    ("outputs", Some(UpdateBoundary::Replace)),
    ("routes", Some(UpdateBoundary::Pause)),
    ("defaultTemplate", Some(UpdateBoundary::Pause)),
    ("commandTimeoutMs", Some(UpdateBoundary::Pause)),
    ("connectTimeoutMs", Some(UpdateBoundary::Pause)),
    ("shutdownTimeoutMs", Some(UpdateBoundary::Pause)),
    ("inputs", Some(UpdateBoundary::Replace)),
];

/// Returns whether an in-place update must replace the idle connection.
pub(crate) fn changes_connection_settings(
    current: &MsSqlStoredProcReactionConfig,
    proposed: &MsSqlStoredProcReactionConfig,
) -> bool {
    current.command_timeout_ms != proposed.command_timeout_ms
        || current.connect_timeout_ms != proposed.connect_timeout_ms
}

/// Classifies the SQL Server fields: the login and transport (Stop) and the
/// routes (Pause). The shared rules (`drasi_storedproc_common::reaction::plan`)
/// classify the cursor identity, the edges, the guarantees, `maxStreams`
/// and the timeouts.
pub(crate) fn fields(
    planner: &mut BoundaryPlanner,
    c: &MsSqlStoredProcReactionConfig,
    p: &MsSqlStoredProcReactionConfig,
) {
    use UpdateBoundary::*;
    planner.field("user", c.user != p.user, Stop);
    planner.field("password", c.password != p.password, Stop);
    planner.field("encryption", c.encryption != p.encryption, Stop);
    planner.field(
        "trustServerCertificate",
        c.trust_server_certificate != p.trust_server_certificate,
        Stop,
    );
    planner.field("tlsCaPem", c.tls_ca_pem != p.tls_ca_pem, Stop);
    planner.field(
        "hostNameInCertificate",
        c.host_name_in_certificate != p.host_name_in_certificate,
        Stop,
    );
    planner.field("routes", c.routes != p.routes, Pause);
    planner.field(
        "defaultTemplate",
        c.default_template != p.default_template,
        Pause,
    );
}

/// Plans an update between two valid configurations.
pub fn plan(
    current: &MsSqlStoredProcReactionConfig,
    proposed: &MsSqlStoredProcReactionConfig,
    inputs_changed: bool,
) -> Assessment {
    drasi_storedproc_common::reaction::plan::<MsSql>(current, proposed, inputs_changed)
}

/// Assesses a host update request without side effects.
///
/// # Errors
///
/// Returns an error if either configuration is invalid.
pub fn assess(request: &UpdateRequest) -> Result<Assessment> {
    drasi_storedproc_common::update::assess::<MsSql>(request)
}
