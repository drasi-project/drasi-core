// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Update rules every stored-procedure reaction applies the same way, before it
//! classifies its own configuration fields.
//!
//! * The graph identity is part of the destination cursor's owner (see
//!   [`crate::owner`]); a change would move every stream's cursor, so it is
//!   unsupported (remove the reaction with Erase and add it again).
//! * The proposed configuration must accept the proposed incoming edges
//!   (every route names an output) before any boundary is planned.
//! * A reconstruction keeps the destination cursor: only a `Recreate` plan
//!   that preserves data is accepted.

use crate::reaction::{plan, StoredProcBackend};
use anyhow::{Context, Result};
use drasi_contracts::{
    component::lifecycle::Assessment, ComponentUpdateData, ComponentUpdateMode, ReactionOutputs,
};
use drasi_plugin_sdk::{
    update_planning::{ensure_same_component, inputs_changed},
    wire::CreateRequest,
    wire::UpdateRequest,
};

/// Why a graph identity change is unsupported.
pub const GRAPH_IDENTITY_CHANGED: &str =
    "the graph identity determines the destination cursor owner";

/// Applies the shared rules, then the field classification ([`plan`]), in
/// this order: the request must keep the component's identity; a changed
/// graph identity (`scope.graph_id`) is unsupported; then both
/// configurations are parsed, each with its own activation-credential
/// binding; then the proposed configuration must accept the proposed
/// incoming edges. A parse or output failure is an error.
pub fn assess<B: StoredProcBackend>(request: &UpdateRequest) -> Result<Assessment> {
    ensure_same_component(request)?;
    fn graph(request: &CreateRequest) -> Option<&str> {
        request.scope.as_ref().map(|scope| scope.graph_id.as_str())
    }
    if graph(&request.current) != graph(&request.proposed) {
        return Ok(Assessment::unsupported(GRAPH_IDENTITY_CHANGED));
    }
    let parse = |request: &CreateRequest| {
        B::parse(&request.configuration, request.activation_credentials_bound)
    };
    let current = parse(&request.current).context("current configuration")?;
    let proposed = parse(&request.proposed).context("proposed configuration")?;
    let outputs =
        ReactionOutputs::from_inputs(&request.proposed.inputs, B::settings(&proposed).outputs)?;
    B::validate_outputs(&proposed, &outputs)?;
    Ok(plan::<B>(&current, &proposed, inputs_changed(request)))
}

/// A reconstruction directive must keep the destination cursor: only
/// `Recreate` with `Preserve` is accepted. `reaction` names the reaction in the
/// error.
pub fn ensure_preserving_reconstruction(
    reaction: &str,
    directive: Option<(ComponentUpdateMode, ComponentUpdateData)>,
) -> Result<()> {
    if let Some((mode, data)) = directive {
        anyhow::ensure!(
            mode == ComponentUpdateMode::Recreate && data == ComponentUpdateData::Preserve,
            "{reaction} reconstruction preserves its destination cursor; only Recreate with \
             Preserve is supported"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_preserving_recreate_reconstructs() {
        use ComponentUpdateData::*;
        use ComponentUpdateMode::*;
        assert!(ensure_preserving_reconstruction("reaction", None).is_ok());
        assert!(ensure_preserving_reconstruction("reaction", Some((Recreate, Preserve))).is_ok());
        for directive in [
            (Recreate, Reset),
            (Recreate, Rebootstrap),
            (InPlace, Preserve),
            (Restart, Preserve),
        ] {
            let error = ensure_preserving_reconstruction("SQL Server reaction", Some(directive))
                .expect_err("refused");
            assert!(error
                .to_string()
                .starts_with("SQL Server reaction reconstruction"));
        }
    }
}
