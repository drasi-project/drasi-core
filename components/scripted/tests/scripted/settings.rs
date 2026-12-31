// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a change of the settings loses.

use drasi_contracts::contract::{prelude::*, testing, ComponentType};
use drasi_scripted_components::*;
use serde_json::{json, Value as Json};

use crate::text;

fn loses(new: Json) -> Result<Loss> {
    testing::loses::<ScriptedModel>(&json!({}), &new, false, vec![])
}

#[test]
fn g6_there_is_a_setting_for_each_mark() -> Result<()> {
    assert_eq!(loses(json!({ "liveSetting": 1 }))?, Loss::None);
    assert_eq!(loses(json!({ "keptSetting": 1 }))?, Loss::Object);
    assert_eq!(loses(json!({ "setting": 1 }))?, Loss::Data);
    Ok(())
}

#[test]
fn g6_the_script_says_what_a_change_loses_and_records_the_question() -> Result<()> {
    let scripts = Scripts::new();
    let (script, other) = (scripts.script("a"), scripts.script("b"));
    let (old, new) = (json!({ "setting": 1 }), json!({ "setting": 2 }));
    let model = ComponentType::of::<ScriptedModel>()?;
    let ask = |name| {
        model.loss_of(&Planned {
            instance_id: scripts.instance(),
            name,
            old: &old,
            new: &new,
            inputs_changed: true,
            transforms_changed: vec!["in".to_owned()],
        })
    };
    script.loses(Ok(Loss::Object));
    assert_eq!(ask("a")?, Loss::Object);
    assert_eq!(ask("a")?, Loss::Object);
    assert_eq!(ask("b")?, Loss::Data);
    script.fail_next(Hook::Loses, Error::permanent("not now"));
    assert_eq!(text(ask("a")), "not now");
    script.hold(Hook::Loses);
    assert_eq!(text(ask("a")), "Loses cannot wait at a gate");
    script.loses(Err(Error::permanent("never")));
    assert_eq!(text(ask("a")), "never");
    let calls = script.calls().into_iter();
    let succeeded: Vec<_> = calls.map(|call| call.succeeded).collect();
    assert_eq!(succeeded, [true, true, false, false, false]);
    script.clear(Hook::Loses);
    assert_eq!(ask("a")?, Loss::Data);

    let asked = With::Change {
        old: Box::new(ScriptedSettings::from_json(&old)?),
        new: Box::new(ScriptedSettings::from_json(&new)?),
        inputs_changed: true,
        transforms_changed: vec!["in".to_owned()],
    };
    assert_eq!(other.calls()[0].with, asked);
    assert_eq!((script.count(Hook::Loses), other.calls()[0].object), (6, 0));
    assert_eq!((script.objects(), script.hooks()), (vec![], vec![]));
    Ok(())
}

#[test]
fn a_password_is_never_shown() -> Result<()> {
    let settings = ScriptedSettings::from_json(&json!({ "password": "swordfish" }))?;
    assert_eq!(settings.password, Some(Secret::new("swordfish")));
    assert!(!format!("{settings:?}").contains("swordfish"));
    let schema = ScriptedSettings::json_schema();
    assert_eq!(schema["properties"]["password"]["writeOnly"], true);
    Ok(())
}
