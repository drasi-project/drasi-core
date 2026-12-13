// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The factory's published metadata and declarations, and the test support
//! the other test modules share.

pub(crate) mod lab;

mod graph;

use super::*;
use drasi_plugin_sdk::__host::ExportedPlugin;
use drasi_plugin_sdk::contracts::ComponentRole;
use drasi_plugin_sdk::testing::{claim_sets, KindDeclarations};
use serde_json::json;

#[test]
fn the_plugin_publishes_one_valid_continuous_model_kind() -> anyhow::Result<()> {
    ExportedPlugin::new(plugin()?)?;
    assert_eq!(PLUGIN_ID, "gpu-lab");
    let metadata = TelemetrySimulatorContinuousModelFactory.metadata();
    assert_eq!(&*metadata.implementation.name, TELEMETRY_SIMULATOR);
    assert_eq!(metadata.role, ComponentRole::ContinuousModel);
    let capabilities = &metadata.capabilities;
    assert!(capabilities.wakeups && capabilities.erases_owned_state);
    assert!(capabilities.bootstrap_optional);
    assert_eq!(capabilities.bounded_bootstrap, Some(PortId::input()));
    assert_eq!(capabilities.output_snapshots, [PortId::output()]);
    assert_eq!(capabilities.output_progress, Some(OutputProgress::Origin));
    assert!(!capabilities.management && capabilities.update_modes.is_empty());
    let details = TelemetrySimulatorContinuousModelFactory
        .configuration()
        .details();
    details.validate_schema(&metadata.configuration)?;
    metadata
        .configuration
        .validate(&json!({"stream": "simulator/out"}))?;
    Ok(())
}

#[test]
fn an_instance_declares_a_volatile_output_with_starting_state() {
    let declarations = KindDeclarations::new(&TelemetrySimulatorContinuousModelFactory);
    for bootstrap in [false, true] {
        let declaration = declarations.declare(
            json!({"stream": "simulator/out", "bootstrap": bootstrap}),
            &[],
        );
        assert_eq!(
            claim_sets(&declaration),
            (
                [
                    Claim::output(
                        Capability::OutputIdentity(IdentityGrade::Volatile),
                        PortId::output()
                    ),
                    Claim::output(Capability::StartingState, PortId::output()),
                ]
                .into(),
                Default::default()
            )
        );
        // The derived `bootstrap` setting asks for the inputs' current rows.
        assert_eq!(
            declaration.relations.upstream_initial_state,
            Some(bootstrap)
        );
        assert!(!declaration.relations.requires_shared_input_cut);
    }
    // A definition writes neither setting: one that is absent defaults.
    assert_eq!(
        declarations
            .declare(json!({"stream": "simulator/out"}), &[])
            .relations
            .upstream_initial_state,
        Some(false)
    );
}

#[test]
fn a_setting_the_kind_does_not_have_is_refused_at_declaration() {
    let declarations = KindDeclarations::new(&TelemetrySimulatorContinuousModelFactory);
    let refusal = declarations.refusal(json!({"stream": "simulator/out", "intervalMs": 25}), &[]);
    assert!(refusal.to_string().contains("intervalMs"), "{refusal}");
    declarations.refusal(json!({}), &[]);
}
