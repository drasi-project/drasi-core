// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Both middleware kinds' lists, declarations, fingerprints and refusals.

use super::*;
use drasi_plugin_sdk::contracts::{Capability, Claim, FingerprintChange, IdentityGrade};
use drasi_plugin_sdk::testing::{claim_sets, ContinuousModelConformance, KindDeclarations};
use serde_json::{json, Value};

fn base() -> Value {
    json!({
        "stream": "m/out",
        "middleware": [{"name": "rename", "kind": "relabel",
                        "config": {"labelMappings": {"Input": "Renamed"}}}],
        "pipeline": ["rename"],
    })
}

/// Without an event map, the stateless middleware gives a new subscriber its
/// input's current state, transformed on read: it relays its input's
/// starting state. With one, it gives none.
#[test]
fn stateless_middleware_relays_its_inputs_starting_state_unless_it_maps_events() {
    let declarations = KindDeclarations::new(&ContinuousMiddlewareFactory);
    let volatile = Claim::output(
        Capability::OutputIdentity(IdentityGrade::Volatile),
        PortId::output(),
    );
    let starting = Claim::output(Capability::StartingState, PortId::output());
    let declared = declarations.declare(base(), &[]);
    assert_eq!(
        claim_sets(&declared),
        (
            [volatile.clone(), starting.clone()].into(),
            Default::default()
        )
    );
    assert_eq!(
        declared.relations.starting_state_relay(&PortId::output()),
        Some(&PortId::input())
    );
    let mut mapped = base();
    mapped["middleware"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "derive", "kind": "map", "config": {}}));
    mapped["pipeline"] = json!(["rename", "derive"]);
    let declared = declarations.declare(mapped, &[]);
    assert_eq!(
        claim_sets(&declared),
        ([volatile].into(), Default::default())
    );
    assert!(declared.relations.relayed_starting_state.is_empty());
    let lists = ContinuousMiddlewareFactory.metadata().kind_capabilities;
    assert!(lists.may_provide.contains(&starting) && !lists.provides.contains(&starting));
}

#[test]
fn stateful_middleware_declares_the_stateful_runtime() -> anyhow::Result<()> {
    let suite = ContinuousModelConformance::new(
        &StatefulContinuousMiddlewareFactory,
        "2f0c8d1e-5a4b-4c3d-9e2f-1a0b9c8d7e6f",
        Vec::new(),
    )?;
    suite.stateful_declaration(&base(), false)?;
    let mut streamed = base();
    streamed["stream"] = json!("other/out");
    let mut undeclared = base();
    undeclared["pipeline"] = json!(["missing"]);
    suite.change_matrix(
        &base(),
        &[
            (streamed, Some(FingerprintChange::None)),
            (undeclared, None),
        ],
    )
}

#[test]
fn a_changed_pipeline_is_a_state_change_and_the_stream_is_wiring() {
    let stateless = KindDeclarations::new(&ContinuousMiddlewareFactory);
    let factory = StatefulContinuousMiddlewareFactory;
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
    let stateless = KindDeclarations::new(&ContinuousMiddlewareFactory);
    let factory = StatefulContinuousMiddlewareFactory;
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

#[test]
fn both_kinds_publish_camel_case_keys() -> anyhow::Result<()> {
    drasi_plugin_sdk::config::ensure_camel_case(&config::definition().published())?;
    drasi_plugin_sdk::config::ensure_camel_case(&config::stateful_definition().published())
}

/// A reconstruction keeps the configured startup: with `bootstrap` it
/// initializes from its input again, so it refuses a directive to reset.
#[test]
fn stateful_middleware_refuses_a_reconstruction_that_contradicts_its_startup() -> anyhow::Result<()>
{
    use drasi_plugin_sdk::contracts::{
        ComponentUpdateData, ComponentUpdateMode, ComponentUpdatePlan,
    };
    let id =
        drasi_plugin_sdk::contracts::ComponentId::try_new("2f0c8d1e-5a4b-4c3d-9e2f-1a0b9c8d7e6f")?;
    let mut configuration = base();
    configuration["bootstrap"] = json!(true);
    let mut request = drasi_plugin_sdk::testing::create_request(
        &StatefulContinuousMiddlewareFactory,
        &id,
        configuration,
    );
    request.update_directive = Some(drasi_plugin_sdk::wire::UpdateDirective {
        operation_id: "update-1".into(),
        plan: ComponentUpdatePlan {
            mode: ComponentUpdateMode::Recreate,
            data: ComponentUpdateData::Reset,
        },
    });
    let refused = StatefulContinuousMiddlewareFactory
        .create(
            &request,
            drasi_plugin_sdk::ControlSender::default(),
            drasi_plugin_sdk::ServiceBindings::none(),
        )
        .err()
        .map(|error| error.to_string());
    assert!(
        refused
            .as_deref()
            .is_some_and(|error| error.contains("reconstruction")),
        "{refused:?}"
    );
    Ok(())
}
