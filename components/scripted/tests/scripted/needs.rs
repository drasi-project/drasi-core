// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Ports and needs come from the settings.

use drasi_contracts::contract::{
    graph_side::{ReadInPort, ReadOutPort, ReadPorts},
    prelude::*,
    ComponentType, Ports,
};
use drasi_scripted_components::*;
use serde_json::json;

use crate::{lone, none, text};

fn names(ports: &Ports) -> (Vec<&str>, Vec<&str>) {
    let ins = ports.in_ports().iter().map(|port| port.name());
    let outs = ports.out_ports().iter().map(|port| port.name());
    (ins.collect(), outs.collect())
}

#[test]
fn c1_each_role_has_its_ports_when_the_settings_name_none() -> Result<()> {
    let source = ComponentType::of::<ScriptedSource>()?;
    assert_eq!(names(&source.ports(&none())?), (vec![], vec!["out"]));
    let model = ComponentType::of::<ScriptedModel>()?;
    assert_eq!(names(&model.ports(&none())?), (vec!["in"], vec!["out"]));
    let reaction = ComponentType::of::<ScriptedReaction>()?;
    assert_eq!(names(&reaction.ports(&none())?), (vec!["in"], vec![]));
    let provider = ComponentType::of::<ScriptedBootstrapProvider>()?;
    assert_eq!(names(&provider.ports(&none())?), (vec![], vec![]));

    let settings = json!({ "inputs": ["a", "b"], "outputs": ["c"], "notices": ["due"] });
    let ports = model.ports(&settings)?;
    assert_eq!(names(&ports), (vec!["a", "b"], vec!["c"]));
    assert_eq!(ports.notice_ports(), ["due"]);
    let refused = source.ports(&json!({ "inputs": ["a"] }));
    assert_eq!(text(refused), "a source has no IN port");
    Ok(())
}

#[test]
fn b2_an_out_port_can_give_no_present_state() -> Result<()> {
    let settings = json!({ "outputs": ["orders", "alerts"], "withoutPresentState": ["alerts"] });
    for kind in [
        ComponentType::of::<ScriptedSource>()?,
        ComponentType::of::<ScriptedModel>()?,
    ] {
        let ports = kind.ports(&settings)?;
        let gives = ports.out_ports().iter().map(|port| port.gives_state());
        assert_eq!(gives.collect::<Vec<_>>(), [true, false]);
        let wrong = kind.ports(&json!({ "withoutPresentState": ["other"] }));
        assert_eq!(text(wrong), "there is no OUT port `other`");
    }
    Ok(())
}

#[test]
fn k4_a_component_needs_and_accepts_what_the_settings_say() -> Result<()> {
    let settings = json!({
        "needs": ["stateStore", "indexStore"],
        "accepts": ["identity"],
    });
    let ports = ComponentType::of::<ScriptedReaction>()?.ports(&settings)?;
    assert_eq!(ports.needed(), [Need::StateStore, Need::IndexStore]);
    assert_eq!(ports.accepted(), [Need::Identity]);
    Ok(())
}

#[tokio::test]
async fn k4_the_identity_provider_of_a_build_is_recorded() -> Result<()> {
    let (mut lone, script) = lone::<ScriptedReaction>(json!({ "needs": ["identity"] })).await?;
    let bank = Identity {
        name: "bank".to_owned(),
    };
    lone.set_identity(Some(bank.clone()));
    lone.rebuild(json!({ "needs": ["identity"] }))?;
    // One that does not ask for it gets none.
    lone.rebuild(none())?;
    let given = |call: usize| match &script.calls()[call].with {
        With::Build { identity, .. } => identity.clone(),
        _ => None,
    };
    assert_eq!((given(3), given(4)), (Some(bank), None));
    Ok(())
}
