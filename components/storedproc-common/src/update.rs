// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Update rules every stored-procedure sink applies the same way, before it
//! classifies its own configuration fields.
//!
//! * The graph identity is part of the destination cursor's owner (see
//!   [`crate::owner`]); a change would move every stream's cursor, so it is
//!   unsupported (remove the sink with Erase and add it again).
//! * The proposed configuration must accept the proposed incoming edges
//!   (every route names an output) before any boundary is planned.
//! * A reconstruction keeps the destination cursor: only a `Recreate` plan
//!   that preserves data is accepted.

use anyhow::{Context, Result};
use drasi_contracts::{lifecycle::Assessment, ComponentUpdateData, ComponentUpdateMode};
use serde_json::Value;

/// Why a graph identity change is unsupported.
pub const GRAPH_IDENTITY_CHANGED: &str =
    "the graph identity determines the destination cursor owner";

/// Applies the shared rules, then the sink's own field classification
/// (`plan`), in this order: a changed graph identity (`graphs`, the current
/// and proposed `scope.graph_id`) is unsupported; then both configurations
/// are parsed with `parse`; then the proposed configuration must accept the
/// proposed incoming edges (`validate_outputs`). A parse or output failure
/// is an error.
pub fn assess<C>(
    graphs: (Option<&str>, Option<&str>),
    configurations: (&Value, &Value),
    parse: impl Fn(&Value) -> Result<C>,
    validate_outputs: impl FnOnce(&C) -> Result<()>,
    plan: impl FnOnce(&C, &C) -> Assessment,
) -> Result<Assessment> {
    if graphs.0 != graphs.1 {
        return Ok(Assessment::unsupported(GRAPH_IDENTITY_CHANGED));
    }
    let current = parse(configurations.0).context("current configuration")?;
    let proposed = parse(configurations.1).context("proposed configuration")?;
    validate_outputs(&proposed)?;
    Ok(plan(&current, &proposed))
}

/// A reconstruction directive must keep the destination cursor: only
/// `Recreate` with `Preserve` is accepted. `sink` names the sink in the
/// error.
pub fn ensure_preserving_reconstruction(
    sink: &str,
    directive: Option<(ComponentUpdateMode, ComponentUpdateData)>,
) -> Result<()> {
    if let Some((mode, data)) = directive {
        anyhow::ensure!(
            mode == ComponentUpdateMode::Recreate && data == ComponentUpdateData::Preserve,
            "{sink} reconstruction preserves its destination cursor; only Recreate with \
             Preserve is supported"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_contracts::lifecycle::UpdateBoundary;
    use serde_json::json;

    fn assess_with(graphs: (Option<&str>, Option<&str>), proposed: Value) -> Result<Assessment> {
        assess(
            graphs,
            (&json!("current"), &proposed),
            |value| {
                anyhow::ensure!(value != "unparsable", "bad");
                Ok(value.as_str().unwrap_or_default().to_owned())
            },
            |proposed: &String| {
                anyhow::ensure!(proposed != "unrouted", "route names no output");
                Ok(())
            },
            pause,
        )
    }

    fn pause(_: &String, _: &String) -> Assessment {
        Assessment::supported(UpdateBoundary::Pause, ComponentUpdateData::Preserve)
    }

    #[test]
    fn graph_identity_outputs_and_parsing_are_checked_before_planning() -> Result<()> {
        let same = (Some("g"), Some("g"));
        assert_eq!(
            assess_with(same, json!("ok"))?,
            pause(&String::new(), &String::new())
        );
        for graphs in [(Some("g"), Some("h")), (Some("g"), None), (None, Some("g"))] {
            // The identity is checked first, even for an invalid proposal.
            assert_eq!(
                assess_with(graphs, json!("unrouted"))?,
                Assessment::unsupported(GRAPH_IDENTITY_CHANGED)
            );
        }
        let error = assess_with(same, json!("unparsable")).expect_err("parse");
        assert!(format!("{error:#}").contains("proposed configuration"));
        assert!(assess_with(same, json!("unrouted")).is_err());
        Ok(())
    }

    #[test]
    fn only_a_preserving_recreate_reconstructs() {
        use ComponentUpdateData::*;
        use ComponentUpdateMode::*;
        assert!(ensure_preserving_reconstruction("sink", None).is_ok());
        assert!(ensure_preserving_reconstruction("sink", Some((Recreate, Preserve))).is_ok());
        for directive in [
            (Recreate, Reset),
            (Recreate, Rebootstrap),
            (InPlace, Preserve),
            (Restart, Preserve),
        ] {
            let error = ensure_preserving_reconstruction("SQL Server sink", Some(directive))
                .expect_err("refused");
            assert!(error
                .to_string()
                .starts_with("SQL Server sink reconstruction"));
        }
    }
}
