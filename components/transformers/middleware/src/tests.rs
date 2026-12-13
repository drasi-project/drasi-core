// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Both middleware kinds' lists, declarations, fingerprints and refusals.

use super::*;
use drasi_plugin_sdk::contracts::{Capability, Claim, FingerprintChange, IdentityGrade};
use drasi_plugin_sdk::testing::{
    assert_stateful_transformer_claims, assert_stateful_transformer_marks, claim_sets,
    KindDeclarations,
};
use serde_json::{json, Value};

fn base() -> Value {
    json!({
        "stream": "m/out",
        "middleware": [{"name": "rename", "kind": "relabel",
                        "config": {"labelMappings": {"Input": "Renamed"}}}],
        "pipeline": ["rename"],
    })
}

#[test]
fn stateless_middleware_always_declares_a_volatile_output_with_starting_state() {
    let declarations = KindDeclarations::new(&MiddlewareTransformerFactory);
    let declared = declarations.declare(base(), &[]);
    assert_eq!(
        claim_sets(&declared),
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
}

#[test]
fn stateful_middleware_declares_the_claims_of_its_storage_profile() {
    let factory = StatefulMiddlewareTransformerFactory;
    let declarations = KindDeclarations::new(&factory);
    assert_stateful_transformer_claims(&declarations, &base());
    assert_stateful_transformer_marks(&declarations, &base(), false);
}

#[test]
fn a_changed_pipeline_is_a_state_change_and_the_stream_is_wiring() {
    let stateless = KindDeclarations::new(&MiddlewareTransformerFactory);
    let factory = StatefulMiddlewareTransformerFactory;
    let stateful = KindDeclarations::new(&factory);
    let mut reordered = base();
    reordered["middleware"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "again", "kind": "relabel",
                     "config": {"labelMappings": {"Renamed": "Input"}}}));
    reordered["pipeline"] = json!(["rename", "again"]);
    let mut streamed = base();
    streamed["stream"] = json!("other/out");
    for (declarations, bound) in [
        (&stateless, &[][..]),
        (&stateful, &[("processing", true)][..]),
    ] {
        assert_eq!(
            declarations.change(base(), reordered.clone(), bound),
            FingerprintChange::State
        );
        assert_eq!(
            declarations.change(base(), streamed.clone(), bound),
            FingerprintChange::None
        );
    }
}

#[test]
fn both_kinds_refuse_a_pipeline_at_the_step_or_declaration_it_names() {
    let stateless = KindDeclarations::new(&MiddlewareTransformerFactory);
    let factory = StatefulMiddlewareTransformerFactory;
    let stateful = KindDeclarations::new(&factory);
    let mut undeclared = base();
    undeclared["pipeline"] = json!(["rename", "missing"]);
    let mut duplicate = base();
    let repeated = duplicate["middleware"][0].clone();
    duplicate["middleware"]
        .as_array_mut()
        .unwrap()
        .push(repeated);
    for (declarations, bound) in [
        (&stateless, &[][..]),
        (&stateful, &[("processing", true)][..]),
    ] {
        for (configuration, field) in [
            (undeclared.clone(), "pipeline[1]"),
            (duplicate.clone(), "middleware[1]"),
        ] {
            assert_eq!(
                declarations.refusal(configuration, bound).field.as_deref(),
                Some(field)
            );
        }
    }
    let mut auto_reset = base();
    auto_reset["recovery"] = json!("autoReset");
    assert_eq!(
        stateful
            .refusal(auto_reset, &[("processing", true)])
            .field
            .as_deref(),
        Some("recovery")
    );
}
